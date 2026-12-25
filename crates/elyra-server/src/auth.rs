//! Authentication for the MySQL protocol: `mysql_native_password` (default) and
//! `caching_sha2_password` (MySQL 8's default plugin, opt-in via
//! `ELYRASQL_AUTH_PLUGIN`).
//!
//! Passwords are never stored in plaintext: ElyraSQL keeps
//! `SHA1(SHA1(password))` (the same digest MySQL stores in
//! `authentication_string`). native_password verifies the challenge/response
//! against it; caching_sha2 obtains the cleartext (over TLS, or RSA-decrypted on
//! a plaintext connection) and checks `SHA1(SHA1(cleartext))` against the stored
//! digest -- the password is never persisted in the clear.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
use elyra_core::users::UserRecord;
use elyra_core::users::{
    account_instance_key, account_lock_key, decode_instance, decode_role_host, decode_user,
    id_host, pick_login, role_flag_key, user_key, valid_account_part, ClientHost, HOST_SEPARATOR,
    LEGACY_INSTANCE, USER_PREFIX,
};
use elyra_core::Privilege;
use elyra_storage::Db;
use sha1::{Digest, Sha1};
use tracing::warn;

/// The account a login uses: its id (`elyra_core::users::account_id`), its
/// digest and its own privilege tier.
#[derive(Debug, Clone)]
pub struct Login {
    pub id: String,
    digest: [u8; 20],
    pub privilege: Privilege,
    /// A role, or an account with `ACCOUNT LOCK`: its password is checked,
    /// and a right one is refused with MySQL's 3118.
    pub locked: bool,
    /// The stored account's instance, read with it
    /// (`elyra_core::users::account_instance_key`; `LEGACY_INSTANCE` for
    /// one stored with none, and for an account configured at startup).
    pub instance: u64,
}

/// A verified login: the account's id, its own tier and its instance
/// ([`Login::instance`]).
pub type Verified = (String, Privilege, u64);

/// Why a login is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// MySQL's 1045: no account, or a wrong password.
    Denied,
    /// MySQL's 3118: the right password for a locked account (or a role).
    Locked,
}

/// Failed-login tracking for one account (brute-force lockout).
#[derive(Default)]
struct FailState {
    fails: u32,
}

/// Failed-login warning threshold (`ELYRASQL_AUTH_MAX_FAILURES`, 0 = disabled).
/// Correct credentials are never locked out by unauthenticated traffic.
fn max_failures() -> u32 {
    std::env::var("ELYRASQL_AUTH_MAX_FAILURES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10)
}

/// Credential store. Accounts come from two places: a `bootstrap` map supplied
/// at startup (the CLI `--user` / `--auth` flags, always valid) and persistent
/// accounts stored in the database under `sys::user::` (created with
/// `CREATE USER` / `GRANT`). When neither exists, all logins are accepted —
/// intended only for local development, and logged loudly by the server.
pub struct Auth {
    bootstrap: HashMap<String, ([u8; 20], Privilege)>,
    db: Option<Db>,
    /// Whether `db` holds an account, as last read.
    stored: StoredAccounts,
    /// Bounded failed-login state: only known accounts are inserted.
    failures: Mutex<HashMap<String, FailState>>,
    /// RSA keypair for `caching_sha2_password` full auth over a non-TLS channel
    /// (the client encrypts the password with this key). Generated on first use.
    rsa: std::sync::OnceLock<RsaKey>,
}

/// Whether the database holds an account, and the schema generation (see
/// [`elyra_storage::schema_generation`]) that was read at: twice the
/// generation, plus one if it does. Zero, which no generation gives, until it
/// is read.
#[derive(Default)]
struct StoredAccounts(std::sync::atomic::AtomicU64);

impl StoredAccounts {
    /// The answer, by `read` when an account may have come or gone since the
    /// last. `None`, which it answers when it cannot tell, is not kept.
    fn any(&self, read: impl FnOnce() -> Option<bool>) -> Option<bool> {
        use std::sync::atomic::Ordering;
        // Before the read: a commit it misses moves the generation past this.
        let generation = elyra_storage::schema_generation();
        let known = self.0.load(Ordering::Acquire);
        if known >> 1 == generation {
            return Some(known & 1 == 1);
        }
        let any = read()?;
        self.0
            .store(generation << 1 | u64::from(any), Ordering::Release);
        Some(any)
    }
}

struct RsaKey {
    private: rsa::PrivateKey,
    public_pem: String,
}

fn generate_rsa() -> RsaKey {
    use rsa::pkcs8::EncodePublicKey;
    let private = rsa::PrivateKey::new(&mut getrandom::SysRng, 2048).expect("RSA keygen");
    let public_pem = private
        .to_public_key()
        .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
        .expect("RSA public PEM");
    RsaKey {
        private,
        public_pem,
    }
}

impl Auth {
    /// Open mode: no bootstrap accounts. Accepts all logins as Admin until a
    /// persistent account exists.
    pub fn open() -> Self {
        Auth {
            bootstrap: HashMap::new(),
            db: None,
            stored: StoredAccounts::default(),
            failures: Mutex::new(HashMap::new()),
            rsa: std::sync::OnceLock::new(),
        }
    }

    /// Require exactly the given user/password, with Admin privileges.
    pub fn single(user: &str, password: &str) -> Self {
        Self::with_users(vec![(
            user.to_string(),
            password.to_string(),
            Privilege::Admin,
        )])
    }

    /// Build from explicit `(user, password, privilege)` triples.
    pub fn with_users(entries: Vec<(String, String, Privilege)>) -> Self {
        let mut bootstrap = HashMap::new();
        for (u, p, priv_) in entries {
            bootstrap.insert(u, (double_sha1(p.as_bytes()), priv_));
        }
        Auth {
            bootstrap,
            db: None,
            stored: StoredAccounts::default(),
            failures: Mutex::new(HashMap::new()),
            rsa: std::sync::OnceLock::new(),
        }
    }

    /// Attach the persistent user store (the live database) so `CREATE USER` /
    /// `GRANT` accounts are honoured.
    pub fn with_db(mut self, db: Db) -> Self {
        self.db = Some(db);
        self
    }

    /// The stored account a login as `user` from `client` uses, by MySQL's
    /// rules ([`elyra_core::users::pick_login`]): of the accounts named
    /// `user` and the anonymous ones, the one with the most specific host
    /// that matches the client. `None` when none matches -- and when the one
    /// that does is anonymous, which ElyraSQL does not log in as: a less
    /// specific account is never tried in its place. A role is returned
    /// locked, as MySQL's are, and so is an account with `ACCOUNT LOCK`.
    fn persistent(&self, user: &str, client: &ClientHost) -> Option<Login> {
        if user.is_empty() || !valid_account_part(user) {
            return None;
        }
        let db = self.db.as_ref()?;
        let snap = db.snapshot().ok()?;
        // (name, host, id), with whether it is a role.
        let mut found: Vec<(String, String, String, bool)> = Vec::new();
        for name in [user, ""] {
            if snap.get(&user_key(name)).ok()?.is_some() {
                let marker = snap.get(&role_flag_key(name)).ok()?;
                let host = marker
                    .as_deref()
                    .map_or_else(|| "%".to_string(), decode_role_host);
                found.push((name.into(), host, name.into(), marker.is_some()));
            }
            let start = user_key(&format!("{name}{HOST_SEPARATOR}"));
            let mut end = start.clone();
            if let Some(last) = end.last_mut() {
                *last += 1;
            }
            for (key, _) in snap.scan_range(&start, Some(&end), 4096).ok()? {
                let id = String::from_utf8(key[USER_PREFIX.len()..].to_vec()).ok()?;
                let role = snap.get(&role_flag_key(&id)).ok()?.is_some();
                found.push((name.into(), id_host(&id), id, role));
            }
        }
        let pairs: Vec<(String, String)> = found
            .iter()
            .map(|(name, host, _, _)| (name.clone(), host.clone()))
            .collect();
        let (name, _, id, role) = &found[pick_login(&pairs, user, client)?];
        if name.is_empty() {
            return None;
        }
        let rec = decode_user(&snap.get(&user_key(id)).ok()??)?;
        let locked = *role || snap.get(&account_lock_key(id)).ok()?.is_some();
        let instance = snap
            .get(&account_instance_key(id))
            .ok()?
            .map_or(LEGACY_INSTANCE, |v| decode_instance(&v));
        Some(Login {
            id: id.clone(),
            digest: rec.digest,
            privilege: rec.privilege,
            locked,
            instance,
        })
    }

    /// Whether any persistent account exists (turns off dev open mode).
    ///
    /// Asked for every statement. It is read again only once the schema has
    /// changed, and never on the runtime's worker: to go over a range of keys,
    /// redb takes the lock a commit holds while it writes its pages out. A
    /// large `UPDATE` kept the worker here for as long, and with it, if it was
    /// the one waiting for the sockets, every other connection.
    fn any_persistent(&self) -> bool {
        let Some(db) = &self.db else {
            return false;
        };
        let read = || {
            elyra_storage::read_batch_in_place(|| {
                let rows = db.snapshot()?.scan_range(USER_PREFIX, None, 1)?;
                Ok(rows.iter().any(|(k, _)| k.starts_with(USER_PREFIX)))
            })
            .ok()
        };
        // A configured persistent store must never become open authentication
        // merely because its account catalogue cannot currently be read.
        self.stored.any(read).unwrap_or(true)
    }

    /// The account a login as `user` from `client` uses: one configured at
    /// startup by that name, which matches any host, or else a stored one
    /// ([`Auth::persistent`]).
    pub fn login(&self, user: &str, client: &ClientHost) -> Option<Login> {
        if let Some((d, p)) = self.bootstrap.get(user) {
            return Some(Login {
                id: user.to_string(),
                digest: *d,
                privilege: *p,
                locked: false,
                instance: LEGACY_INSTANCE,
            });
        }
        // Off the worker, as in `any_persistent`.
        elyra_storage::read_batch_in_place(|| Ok(self.persistent(user, client)))
            .ok()
            .flatten()
    }

    /// True when authentication is disabled (no accounts at all).
    pub fn is_open(&self) -> bool {
        self.bootstrap.is_empty() && !self.any_persistent()
    }

    /// Verify a `mysql_native_password` handshake response for `username`
    /// from `client`, against the one account the login uses: that account
    /// when the password is its, else `None`.
    ///
    /// The client sends `token = SHA1(pw) XOR SHA1(salt || SHA1(SHA1(pw)))`.
    /// We recover `SHA1(pw)` and confirm `SHA1(SHA1(pw))` matches the stored
    /// digest.
    pub fn verify(
        &self,
        username: &[u8],
        client: &ClientHost,
        salt: &[u8],
        auth_data: &[u8],
    ) -> Result<Verified, Refusal> {
        self.check(username, client, |digest| {
            native_matches(digest, salt, auth_data)
        })
    }

    /// A login as `username` from `client`, `matches` checking what the
    /// client sent against the account's digest. As in MySQL, a locked
    /// account's password is checked first: a wrong one is 1045, a right one
    /// 3118.
    fn check(
        &self,
        username: &[u8],
        client: &ClientHost,
        matches: impl Fn(&[u8; 20]) -> bool,
    ) -> Result<Verified, Refusal> {
        let user = std::str::from_utf8(username).map_err(|_| Refusal::Denied)?;
        if self.is_open() {
            return Ok((user.to_string(), Privilege::Admin, LEGACY_INSTANCE));
        }
        let account = self.login(user, client);
        let ok = account.as_ref().is_some_and(|a| matches(&a.digest));
        self.count_failure(account.as_ref(), ok);
        match account {
            Some(a) if ok && a.locked => Err(Refusal::Locked),
            Some(a) if ok => Ok((a.id, a.privilege, a.instance)),
            _ => Err(Refusal::Denied),
        }
    }

    /// Brute-force accounting for one login attempt at `account`: only known
    /// accounts are tracked.
    fn count_failure(&self, account: Option<&Login>, ok: bool) {
        let threshold = max_failures();
        let Some(account) = account else {
            return;
        };
        if threshold == 0 {
            return;
        }
        let user = elyra_core::users::id_name(&account.id);
        let mut map = self.failures.lock().unwrap();
        if ok {
            map.remove(&account.id);
        } else {
            let f = map.entry(account.id.clone()).or_default();
            f.fails += 1;
            if f.fails >= threshold {
                f.fails = 0;
                warn!(user, "authentication failure threshold reached");
            } else {
                warn!(user, fails = f.fails, "failed login");
            }
        }
    }

    /// Whether the account a login uses needs a password (so
    /// `caching_sha2_password` must run full authentication). Open mode and
    /// empty-password accounts do not.
    pub fn requires_password(&self, username: &[u8], client: &ClientHost) -> bool {
        if self.is_open() {
            return false;
        }
        match std::str::from_utf8(username)
            .ok()
            .and_then(|u| self.login(u, client))
        {
            Some(account) => !ct_eq(&account.digest, &double_sha1(b"")),
            None => true, // unknown user: force full auth (which then fails)
        }
    }

    /// Verify a cleartext password (the `caching_sha2_password` full-auth path),
    /// with the same brute-force lockout accounting as [`verify`].
    pub fn verify_cleartext(
        &self,
        username: &[u8],
        client: &ClientHost,
        password: &[u8],
    ) -> Result<Verified, Refusal> {
        let digest = double_sha1(password);
        self.check(username, client, |stored| ct_eq(&digest, stored))
    }

    /// Whether `name` is an account configured at startup (`--user`,
    /// `--auth`).
    pub fn is_startup_account(&self, name: &str) -> bool {
        self.bootstrap.contains_key(name)
    }

    /// The tier the account `name` was configured with at startup.
    pub fn startup_tier(&self, name: &str) -> Option<Privilege> {
        self.bootstrap.get(name).map(|(_, privilege)| *privilege)
    }

    /// The accounts configured at startup, by name, and whether each has a
    /// password.
    pub fn startup_accounts(&self) -> Vec<(String, bool)> {
        let empty = double_sha1(b"");
        let mut accounts: Vec<_> = self
            .bootstrap
            .iter()
            .map(|(name, (digest, _))| (name.clone(), *digest != empty))
            .collect();
        accounts.sort();
        accounts
    }

    /// Whether any account is configured at startup (`--user`, `--auth`).
    pub fn has_startup_accounts(&self) -> bool {
        !self.bootstrap.is_empty()
    }

    /// PEM (SPKI) of the RSA public key clients use to encrypt the password for
    /// `caching_sha2_password` full auth over a non-TLS connection.
    pub fn caching_sha2_public_key_pem(&self) -> String {
        self.rsa.get_or_init(generate_rsa).public_pem.clone()
    }

    /// Decrypt an RSA-OAEP(SHA-1) ciphertext from a `caching_sha2_password`
    /// full-auth exchange (returns `password XOR nonce`, still to be un-XORed).
    pub fn caching_sha2_decrypt(&self, ciphertext: &[u8]) -> Option<Vec<u8>> {
        let key = self.rsa.get_or_init(generate_rsa);
        key.private.oaep_decrypt::<sha1::Sha1>(ciphertext).ok()
    }
}

/// The raw `mysql_native_password` challenge/response check against
/// `stored`, `SHA1(SHA1(pw))`.
fn native_matches(stored: &[u8; 20], salt: &[u8], auth_data: &[u8]) -> bool {
    if auth_data.is_empty() {
        // Empty password path.
        return ct_eq(stored, &double_sha1(b""));
    }
    if auth_data.len() != 20 {
        return false;
    }
    let mut h = Sha1::new();
    h.update(salt);
    h.update(stored);
    let token = h.finalize();
    let mut stage1 = [0u8; 20];
    for i in 0..20 {
        stage1[i] = auth_data[i] ^ token[i];
    }
    ct_eq(&sha1(&stage1), stored)
}

/// Constant-time byte comparison (no early exit) to avoid password-hash timing
/// attacks.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sha1(bytes: &[u8]) -> [u8; 20] {
    let d = Sha1::digest(bytes);
    let mut out = [0u8; 20];
    out.copy_from_slice(&d);
    out
}

fn double_sha1(pw: &[u8]) -> [u8; 20] {
    sha1(&sha1(pw))
}

/// Generate a fresh per-connection salt of printable, non-`\0`/`$` bytes,
/// using the OS cryptographically-secure RNG (`getrandom`). Falls back to a
/// clock+counter PRNG only if the OS RNG is unavailable.
pub fn generate_salt() -> [u8; 20] {
    let mut raw = [0u8; 20];
    if getrandom::fill(&mut raw).is_err() {
        // Extremely rare fallback: seed a weak PRNG from the clock + a counter.
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let mut x = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
            ^ COUNTER
                .fetch_add(0x9E3779B97F4A7C15, Ordering::Relaxed)
                .wrapping_mul(0xD1B54A32D192ED03);
        for b in raw.iter_mut() {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            *b = (x.wrapping_mul(0x2545F4914F6CDD1D) >> 56) as u8;
        }
    }
    let mut salt = [0u8; 20];
    for (b, r) in salt.iter_mut().zip(raw) {
        // Map into printable ASCII 0x21..=0x7e, avoiding '\0' and '$'.
        let mut c = 0x21 + (r as u32 % (0x7e - 0x21));
        if c == b'$' as u32 {
            c += 1;
        }
        *b = c as u8;
    }
    salt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> ClientHost {
        ClientHost::parse("127.0.0.1")
    }

    #[test]
    fn open_mode_accepts_all() {
        assert!(Auth::open()
            .verify(b"anyone", &local(), b"salt................", b"")
            .is_ok());
    }

    /// What a client encrypts with the key it is sent is read back; anything
    /// else is refused.
    #[test]
    fn caching_sha2_rsa_roundtrip() {
        use rsa::pkcs8::DecodePublicKey;
        let auth = Auth::open();
        let pem = auth.caching_sha2_public_key_pem();
        let public = rsa::PublicKey::from_public_key_pem(&pem).unwrap();
        let mut sent = public.oaep_encrypt::<sha1::Sha1>(b"s3cret\0").unwrap();
        assert_eq!(sent.len(), 256, "a 2048-bit key");
        assert_eq!(auth.caching_sha2_decrypt(&sent).unwrap(), b"s3cret\0");
        sent[100] ^= 1;
        assert_eq!(auth.caching_sha2_decrypt(&sent), None);
        assert_eq!(auth.caching_sha2_decrypt(b"short"), None);
    }

    #[test]
    fn native_password_roundtrip() {
        // Reproduce what a client computes, then verify it.
        let salt = generate_salt();
        let stored = double_sha1(b"s3cret");
        let stage1 = sha1(b"s3cret");
        let mut h = Sha1::new();
        h.update(salt);
        h.update(stored);
        let token = h.finalize();
        let mut resp = [0u8; 20];
        for i in 0..20 {
            resp[i] = stage1[i] ^ token[i];
        }
        let auth = Auth::single("root", "s3cret");
        assert!(auth.verify(b"root", &local(), &salt, &resp).is_ok());
        assert!(auth.verify(b"root", &local(), &salt, &[0u8; 20]).is_err());
        assert!(auth.verify(b"nobody", &local(), &salt, &resp).is_err());
    }

    #[test]
    fn salts_differ() {
        assert_ne!(generate_salt(), generate_salt());
    }

    /// The database is open to anyone until the commit that stores its first
    /// account, and closed from then on, however often others ask meanwhile.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_account_closes_the_server_at_once() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let db = Db::in_memory().expect("in-memory database");
        let auth = std::sync::Arc::new(Auth::open().with_db(db.clone()));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let askers: Vec<_> = (0..3)
            .map(|_| {
                let (auth, stop) = (auth.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::black_box(auth.is_open());
                    }
                })
            })
            .collect();
        let account = elyra_core::users::encode_user(&UserRecord {
            digest: double_sha1(b"pw"),
            privilege: Privilege::Read,
        });
        assert!(auth.is_open());
        for round in 0..300 {
            db.commit(vec![(user_key("a"), account.clone())], vec![])
                .await
                .expect("store the account");
            assert!(!auth.is_open(), "round {round}");
            let refused = auth.verify(b"b", &local(), b"salt................", b"");
            assert_eq!(refused, Err(Refusal::Denied), "round {round}");
            db.commit(vec![], vec![user_key("a")])
                .await
                .expect("drop the account");
            assert!(auth.is_open(), "round {round}");
        }
        stop.store(true, Ordering::Relaxed);
        for asker in askers {
            asker.join().expect("asker");
        }
    }

    /// Whether there are accounts is not read for every statement, and an
    /// answer that could not be read is not kept.
    #[test]
    fn stored_accounts_are_read_when_they_may_have_changed() {
        let stored = StoredAccounts::default();
        assert_eq!(stored.any(|| None), None);
        let mut reads = 0;
        for _ in 0..10_000 {
            let any = stored.any(|| {
                reads += 1;
                Some(true)
            });
            assert_eq!(any, Some(true));
        }
        // Once, but for what other tests in this process change.
        assert!((1..5_000).contains(&reads), "{reads} reads");
    }

    #[tokio::test]
    async fn persistent_role_is_not_a_login_account() {
        let db = Db::in_memory().expect("in-memory database");
        let role = UserRecord {
            digest: double_sha1(b""),
            privilege: Privilege::Admin,
        };
        db.commit(
            vec![
                (user_key("reporting"), elyra_core::users::encode_user(&role)),
                (role_flag_key("reporting"), vec![1]),
            ],
            vec![],
        )
        .await
        .expect("store role");

        let auth = Auth::open().with_db(db);
        assert!(!auth.is_open());
        assert!(auth
            .verify(b"reporting", &local(), &generate_salt(), b"")
            .is_err());
        assert!(auth.verify_cleartext(b"reporting", &local(), b"").is_err());
    }

    /// Store `(name, host, password, role)` accounts as the engine does.
    async fn stored(accounts: &[(&str, &str, &str, bool)]) -> Auth {
        let db = Db::in_memory().expect("in-memory database");
        let mut puts = Vec::new();
        for (name, host, password, role) in accounts {
            let id = elyra_core::users::account_id(name, host);
            let rec = UserRecord {
                digest: double_sha1(password.as_bytes()),
                privilege: Privilege::Read,
            };
            puts.push((user_key(&id), elyra_core::users::encode_user(&rec)));
            if *role {
                puts.push((
                    role_flag_key(&id),
                    elyra_core::users::encode_role_host(host),
                ));
            }
        }
        db.commit(puts, vec![]).await.expect("store accounts");
        Auth::open().with_db(db)
    }

    fn login_id(auth: &Auth, user: &str, client: &str, password: &str) -> Option<String> {
        auth.verify_cleartext(
            user.as_bytes(),
            &ClientHost::parse(client),
            password.as_bytes(),
        )
        .ok()
        .map(|(id, _, _)| id)
    }

    /// `'u'@'localhost'` and `'u'@'%'` are two accounts: a loopback client
    /// uses the first and only its password, as MySQL 8.4.3 does (measured:
    /// the other's password is 1045); another client the second.
    #[tokio::test]
    async fn a_login_uses_the_most_specific_matching_account_only() {
        let auth = stored(&[
            ("u", "localhost", "pw-local-1", false),
            ("u", "%", "pw-any-1", false),
        ])
        .await;
        let local = elyra_core::users::account_id("u", "localhost");
        assert_eq!(
            login_id(&auth, "u", "127.0.0.1", "pw-local-1"),
            Some(local.clone())
        );
        assert_eq!(login_id(&auth, "u", "::1", "pw-local-1"), Some(local));
        assert_eq!(login_id(&auth, "u", "127.0.0.1", "pw-any-1"), None);
        assert_eq!(
            login_id(&auth, "u", "10.0.0.5", "pw-any-1"),
            Some("u".into())
        );
        assert_eq!(login_id(&auth, "u", "10.0.0.5", "pw-local-1"), None);
        assert_eq!(login_id(&auth, "U", "127.0.0.1", "pw-local-1"), None);
    }

    /// An account whose host does not match the client is no account for it.
    #[tokio::test]
    async fn an_account_at_another_host_is_refused() {
        let auth = stored(&[("w", "10.0.0.%", "pw-1", false)]).await;
        assert_eq!(login_id(&auth, "w", "127.0.0.1", "pw-1"), None);
        assert!(auth.requires_password(b"w", &ClientHost::parse("127.0.0.1")));
        assert_eq!(
            login_id(&auth, "w", "10.0.0.7", "pw-1"),
            Some(elyra_core::users::account_id("w", "10.0.0.%"))
        );
    }

    /// When the account MySQL would pick is a role (a locked account in
    /// MySQL: 3118) or anonymous, the login is refused: a less specific
    /// account of that name is never used in its place.
    #[tokio::test]
    async fn a_role_or_an_anonymous_account_is_never_logged_in_as() {
        let auth = stored(&[
            ("r", "localhost", "", true),
            ("r", "%", "pw-1", false),
            ("", "localhost", "", false),
            ("x", "%", "pw-1", false),
        ])
        .await;
        assert_eq!(login_id(&auth, "r", "127.0.0.1", "pw-1"), None);
        assert_eq!(login_id(&auth, "r", "127.0.0.1", ""), None);
        // As in MySQL 8.4.3 (measured): the role's own password -- none --
        // is 3118, another 1045.
        let local = ClientHost::parse("127.0.0.1");
        assert_eq!(
            auth.verify_cleartext(b"r", &local, b""),
            Err(Refusal::Locked)
        );
        assert_eq!(
            auth.verify_cleartext(b"r", &local, b"pw-1"),
            Err(Refusal::Denied)
        );
        assert_eq!(login_id(&auth, "r", "10.0.0.1", "pw-1"), Some("r".into()));
        // MySQL would log `x` in from localhost as ''@'localhost'.
        assert_eq!(login_id(&auth, "x", "127.0.0.1", "pw-1"), None);
        assert_eq!(login_id(&auth, "x", "127.0.0.1", ""), None);
        assert_eq!(login_id(&auth, "x", "10.0.0.1", "pw-1"), Some("x".into()));
        assert_eq!(login_id(&auth, "nobody", "127.0.0.1", ""), None);
    }

    /// An anonymous account stored by an earlier version (`CREATE USER ''`)
    /// let a client that sent an empty user name in, and that session ran as
    /// the server itself, which reads every table. It is refused now.
    #[tokio::test]
    async fn an_empty_user_name_never_logs_in() {
        let auth = stored(&[("", "%", "", false), ("v", "%", "pw-1", false)]).await;
        assert_eq!(login_id(&auth, "", "127.0.0.1", ""), None);
        assert_eq!(login_id(&auth, "", "10.0.0.1", ""), None);
        assert!(auth
            .verify(b"", &ClientHost::parse("127.0.0.1"), &generate_salt(), b"")
            .is_err());
        assert_eq!(login_id(&auth, "nobody", "10.0.0.1", ""), None);
    }

    /// A name that holds the separator of account ids is refused before any
    /// lookup: no login names an id.
    #[tokio::test]
    async fn a_user_name_with_a_nul_is_refused() {
        let auth = stored(&[("u", "localhost", "pw-1", false)]).await;
        assert_eq!(login_id(&auth, "u\0localhost", "10.0.0.1", "pw-1"), None);
    }

    /// A locked account (`ACCOUNT LOCK`) checks its password, as MySQL
    /// 8.4.3 does (measured): the right one is 3118, a wrong one 1045; and
    /// a locked `'u'@'localhost'` is not passed over for `'u'@'%'`.
    #[tokio::test]
    async fn a_locked_account_is_refused_after_its_password() {
        let auth = stored(&[
            ("lk", "localhost", "pw-lk-1", false),
            ("lk", "%", "pw-lk-1", false),
        ])
        .await;
        let db = auth.db.clone().unwrap();
        db.commit(
            vec![(
                account_lock_key(&elyra_core::users::account_id("lk", "localhost")),
                vec![1],
            )],
            vec![],
        )
        .await
        .unwrap();
        let local = ClientHost::parse("127.0.0.1");
        assert_eq!(
            auth.verify_cleartext(b"lk", &local, b"pw-lk-1"),
            Err(Refusal::Locked)
        );
        assert_eq!(
            auth.verify_cleartext(b"lk", &local, b"wrong"),
            Err(Refusal::Denied)
        );
        assert_eq!(
            login_id(&auth, "lk", "10.0.0.1", "pw-lk-1"),
            Some("lk".into())
        );
    }
}
