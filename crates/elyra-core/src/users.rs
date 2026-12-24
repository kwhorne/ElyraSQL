//! Persistent user accounts and privilege mapping.
//!
//! User accounts live in the single database file under the `sys::user::`
//! keyspace, so `CREATE USER` / `GRANT` survive restarts and are the one source
//! of truth shared by the SQL engine (which writes them) and the server's
//! authenticator (which reads them). Passwords are stored only as
//! `SHA1(SHA1(password))` — never in clear text.

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use crate::Privilege;

/// Key prefix for persistent user records.
pub const USER_PREFIX: &[u8] = b"sys::user::";

/// A stored account: password digest plus a global privilege level.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserRecord {
    /// `SHA1(SHA1(password))` — the same digest MySQL keeps.
    pub digest: [u8; 20],
    /// Coarse global privilege (Read / Write / Admin).
    pub privilege: Privilege,
}

/// What separates an account's name from its host in the id it is stored
/// under ([`account_id`]). A NUL ends the user name in MySQL's handshake, so
/// no login and no older ElyraSQL can name an id that holds one.
pub const HOST_SEPARATOR: char = '\0';

/// What a `:` in a host (`'u'@'::1'`) is stored as inside an id: keys are
/// split at `::`, so an id never holds one.
const HOST_COLON: char = '\u{1}';

/// The id an account `name`@`host` is stored under: its `sys::user::`,
/// grant and role keys all use it in place of a name.
///
/// `'u'@'%'` is `u`, as every account was stored before accounts had hosts:
/// an account from before reads as `'u'@'%'`, with no file conversion, and
/// one stored now reads the same in an older version. Any other host is
/// appended after [`HOST_SEPARATOR`]. An older version sees such an account
/// as a name no client can send, so it can neither log in nor be mistaken
/// for `'u'@'%'` there.
///
/// One exception, from 1.13.35, when roles had a host and users did not: a
/// role created then with another host than `%` is stored under its bare
/// name, its host in its role marker. Resolving an account checks for it
/// (`users::resolve_account` in the engine).
pub fn account_id(name: &str, host: &str) -> String {
    if host == "%" {
        return name.to_string();
    }
    let mut id = String::with_capacity(name.len() + host.len() + 1);
    id.push_str(name);
    id.push(HOST_SEPARATOR);
    id.extend(host.chars().map(|c| if c == ':' { HOST_COLON } else { c }));
    id
}

/// The name part of an account id ([`account_id`]).
pub fn id_name(id: &str) -> &str {
    id.split_once(HOST_SEPARATOR).map_or(id, |(name, _)| name)
}

/// The host an account id names: `%` for a bare name. (A role from 1.13.35
/// stored under its bare name has its host in its role marker instead.)
pub fn id_host(id: &str) -> String {
    match id.split_once(HOST_SEPARATOR) {
        Some((_, host)) => host
            .chars()
            .map(|c| if c == HOST_COLON { ':' } else { c })
            .collect(),
        None => "%".into(),
    }
}

/// Whether `part` can be an account's name or host: the characters ids are
/// built with are refused.
pub fn valid_account_part(part: &str) -> bool {
    !part.contains([HOST_SEPARATOR, HOST_COLON])
}

/// A client as login matching sees it: its address, and the host name it
/// goes by. ElyraSQL resolves no names: a loopback address is `localhost`,
/// as MySQL resolves it, and any other client has its address alone, as
/// with MySQL's `skip_name_resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientHost {
    /// The address, as `127.0.0.1` (an IPv4-mapped IPv6 address in its IPv4
    /// form).
    pub ip: String,
    /// `localhost` for a loopback address, else none.
    pub name: Option<String>,
}

impl ClientHost {
    /// The client at `ip`.
    pub fn from_ip(ip: std::net::IpAddr) -> Self {
        let ip = match ip {
            std::net::IpAddr::V6(v6) => v6
                .to_ipv4_mapped()
                .map_or(std::net::IpAddr::V6(v6), std::net::IpAddr::V4),
            v4 => v4,
        };
        ClientHost {
            ip: ip.to_string(),
            name: ip.is_loopback().then(|| "localhost".to_string()),
        }
    }

    /// The client at `addr` (an IP address), or, if it is none, the client
    /// known by that name.
    pub fn parse(addr: &str) -> Self {
        match addr.parse::<std::net::IpAddr>() {
            Ok(ip) => Self::from_ip(ip),
            Err(_) => ClientHost {
                ip: String::new(),
                name: Some(addr.to_ascii_lowercase()),
            },
        }
    }

    /// A view definer's host, as MySQL matches it to an account: a client
    /// known by that name, and by that address when it is an IPv4 one.
    /// Unlike a login's, `127.0.0.1` is no `localhost` here (MySQL compares
    /// the definer's host as it is written).
    pub fn definer(host: &str) -> Self {
        ClientHost {
            ip: host
                .parse::<std::net::Ipv4Addr>()
                .map(|ip| ip.to_string())
                .unwrap_or_default(),
            name: Some(host.to_lowercase()),
        }
    }

    /// What `USER()` shows as the client's host: its name, else its address.
    pub fn shown(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.ip.clone())
    }
}

/// A host that is an IPv4 address, as `(address, mask)`: an
/// `address/netmask` (`'u'@'10.0.0.0/255.255.255.0'`, or the CIDR form
/// `10.0.0.0/24`), or one address, whose mask is all ones. As in MySQL, the
/// address must have no bits outside the mask: otherwise it is no address,
/// and matches only as a name, which no client has.
fn ip_host(host: &str) -> Option<(u32, u32)> {
    let Some((addr, mask)) = host.split_once('/') else {
        return host
            .parse::<std::net::Ipv4Addr>()
            .ok()
            .map(|addr| (u32::from(addr), u32::MAX));
    };
    let addr: std::net::Ipv4Addr = addr.parse().ok()?;
    let mask = match mask.parse::<std::net::Ipv4Addr>() {
        Ok(mask) => u32::from(mask),
        Err(_) => {
            let bits: u32 = mask.parse().ok().filter(|b| *b <= 32)?;
            if mask.starts_with('+') || mask.len() > 2 {
                return None;
            }
            u32::MAX.checked_shl(32 - bits).unwrap_or(0)
        }
    };
    // A netmask is ones then zeros.
    if mask.leading_ones() + mask.trailing_zeros() != 32 {
        return None;
    }
    let addr = u32::from(addr);
    (addr & mask == addr).then_some((addr, mask))
}

/// MySQL's `wild_compare`: `pattern` with `%` (any run), `_` (one
/// character) and `\` (the next character as it is), against `text`;
/// case-insensitive when `fold`.
fn wild_match(text: &str, pattern: &str, fold: bool) -> bool {
    enum Tok {
        Any,
        One,
        Lit(char),
    }
    let mut toks = Vec::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        toks.push(match c {
            '%' => Tok::Any,
            '_' => Tok::One,
            '\\' if chars.peek().is_some() => Tok::Lit(chars.next().unwrap_or('\\')),
            c => Tok::Lit(c),
        });
    }
    let text: Vec<char> = text.chars().collect();
    let eq = |a: char, b: char| {
        if fold {
            a.to_lowercase().eq(b.to_lowercase())
        } else {
            a == b
        }
    };
    // Greedy, going back to the last `%`: linear in each, no recursion.
    let (mut t, mut p) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match toks.get(p) {
            Some(Tok::Any) => {
                star = Some((p, t));
                p += 1;
            }
            Some(Tok::One) => {
                t += 1;
                p += 1;
            }
            Some(Tok::Lit(c)) if eq(text[t], *c) => {
                t += 1;
                p += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    p = sp + 1;
                    t = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    toks[p..].iter().all(|tok| matches!(tok, Tok::Any))
}

/// Whether an account's `host` matches `client`, as MySQL compares them at
/// login: an empty host matches any client; an IPv4 address or netmask the
/// client's IPv4 address within it; any other host, as a pattern, the
/// client's name (case-insensitively) or its address.
pub fn host_matches(host: &str, client: &ClientHost) -> bool {
    if host.is_empty() {
        return true;
    }
    if let Some((addr, mask)) = ip_host(host) {
        return client
            .ip
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| u32::from(ip) & mask == addr);
    }
    client
        .name
        .as_ref()
        .is_some_and(|name| wild_match(name, host, true))
        || (!client.ip.is_empty() && wild_match(&client.ip, host, false))
}

/// MySQL's `get_sort` for one string: 128 for one without wildcards, 0 for
/// the empty string, else how far in its first wildcard is (a later one is
/// more specific; `%` alone is 1).
fn wild_sort(s: &str) -> u32 {
    let chars: Vec<char> = s.chars().collect();
    let mut seen = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            i += 2;
            seen = 128;
            continue;
        }
        if c == '%' || c == '_' {
            let mut pos = i as u32 + 1;
            if !(pos == 1 && c == '%' && i + 1 == chars.len()) {
                pos += 1;
            }
            return pos.min(127);
        }
        seen = 128;
        i += 1;
    }
    seen
}

/// The order MySQL tries accounts in at login, most specific first: IPv4
/// hosts first -- an address, then netmasks, the wider mask later -- then by
/// host -- a name, then patterns by how late their first wildcard is, `%`,
/// the empty host last -- then by user (a named account before an anonymous
/// one), then by host text. `a` and `b` are `(user, host)`.
///
/// Measured on MySQL 8.4.3, from `127.0.0.1`: `127.0.0.1` before
/// `127.0.0.0/255.0.0.0` before `localhost` and `127.0.0.%`; `127.0.0.0/24`
/// before `%`; `127.0.0.%` before `local%` and `127.%`; `%` before the empty
/// host.
pub fn login_order(a: (&str, &str), b: (&str, &str)) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (ip_host(a.1), ip_host(b.1)) {
        (Some((_, ma)), Some((_, mb))) if ma != mb => return mb.cmp(&ma),
        (Some(_), Some(_)) => {
            return a
                .1
                .as_bytes()
                .cmp(b.1.as_bytes())
                .then_with(|| b.0.as_bytes().cmp(a.0.as_bytes()))
        }
        (Some(_), None) => return Ordering::Less,
        (None, Some(_)) => return Ordering::Greater,
        (None, None) => {}
    }
    let sort = |(user, host): (&str, &str)| (wild_sort(host) << 8) | wild_sort(user);
    sort(b)
        .cmp(&sort(a))
        .then_with(|| a.1.as_bytes().cmp(b.1.as_bytes()))
        .then_with(|| b.0.as_bytes().cmp(a.0.as_bytes()))
}

/// Which of `accounts` -- `(user, host)`, the user empty for an anonymous
/// account -- a login as `user` from `client` uses, by MySQL's rules: the
/// first in [`login_order`] whose user is `user` or anonymous and whose host
/// matches the client. Its index, or `None` when none matches.
///
/// Only that one is tried: a wrong password for it is refused, even if a
/// less specific account would have taken the password, as in MySQL.
pub fn pick_login(accounts: &[(String, String)], user: &str, client: &ClientHost) -> Option<usize> {
    let mut order: Vec<usize> = (0..accounts.len()).collect();
    order.sort_by(|&a, &b| {
        login_order(
            (&accounts[a].0, &accounts[a].1),
            (&accounts[b].0, &accounts[b].1),
        )
    });
    order.into_iter().find(|&i| {
        let (name, host) = &accounts[i];
        (name.is_empty() || name == user) && host_matches(host, client)
    })
}

/// Storage key for a user record.
pub fn user_key(name: &str) -> Vec<u8> {
    let mut k = USER_PREFIX.to_vec();
    k.extend_from_slice(name.as_bytes());
    k
}

/// Key prefix for per-table grants of one user.
pub fn table_grant_prefix(user: &str) -> Vec<u8> {
    format!("sys::tgrant::{user}::").into_bytes()
}

/// Key prefix for the roles granted to one user.
pub fn role_member_prefix(user: &str) -> Vec<u8> {
    format!("sys::rolemember::{user}::").into_bytes()
}

/// Key prefix for a user's per-column SELECT grants on one table.
pub fn col_grant_prefix(user: &str, table: &str) -> Vec<u8> {
    format!("sys::colgrant::{user}::{}::", table.to_ascii_lowercase()).into_bytes()
}

/// Storage key for a user's SELECT grant on `table.column`.
pub fn col_grant_key(user: &str, table: &str, column: &str) -> Vec<u8> {
    let mut k = col_grant_prefix(user, table);
    k.extend_from_slice(column.to_ascii_lowercase().as_bytes());
    k
}

/// Storage key for "`user` is a member of `role`".
pub fn role_member_key(user: &str, role: &str) -> Vec<u8> {
    let mut k = role_member_prefix(user);
    k.extend_from_slice(role.as_bytes());
    k
}

/// Key prefix for one user's default roles (`SET DEFAULT ROLE`): the roles
/// `SET ROLE DEFAULT` activates.
pub fn default_role_prefix(user: &str) -> Vec<u8> {
    format!("sys::defaultrole::{user}::").into_bytes()
}

/// Storage key for "`role` is one of `user`'s default roles".
pub fn default_role_key(user: &str, role: &str) -> Vec<u8> {
    let mut k = default_role_prefix(user);
    k.extend_from_slice(role.as_bytes());
    k
}

/// Marker key prefix distinguishing a principal that is a role (vs a login user).
/// Its value is the role's host ([`encode_role_host`]).
pub fn role_flag_key(role: &str) -> Vec<u8> {
    format!("sys::role::{role}").into_bytes()
}

/// The marker of a locked account (`ACCOUNT LOCK`): it exists while the
/// account is locked. A role is locked without one, as in MySQL. Versions
/// that predate account locking do not read it: there a locked account logs
/// in.
pub fn account_lock_key(id: &str) -> Vec<u8> {
    format!("sys::acctlock::{id}").into_bytes()
}

/// The instance of an account: a value written when it is created, under
/// its id, and deleted with it. An account dropped and created again under
/// the same id is another instance, and a session logged in as the first
/// holds nothing of the second. An account created before instances were
/// recorded has none ([`LEGACY_INSTANCE`]). Versions that predate it do not
/// read it.
pub fn account_instance_key(id: &str) -> Vec<u8> {
    format!("sys::acctinst::{id}").into_bytes()
}

/// The instance of an account stored with none: created by a version that
/// recorded none. A recorded instance is never this.
pub const LEGACY_INSTANCE: u64 = 0;

/// A recorded instance ([`account_instance_key`]); a malformed one reads as
/// [`LEGACY_INSTANCE`], which matches no recorded instance.
pub fn decode_instance(bytes: &[u8]) -> u64 {
    bytes
        .try_into()
        .map(u64::from_le_bytes)
        .unwrap_or(LEGACY_INSTANCE)
}

/// The value of a role's marker: its host part, as MySQL's `'r'@'host'`.
/// `%` -- the default, and every role stored before roles had hosts -- is
/// the single byte `1` they were stored with; any other host is `@` and the
/// host. A host is lower-cased first: MySQL stores `'r'@'LocalHost'` as
/// `localhost`.
pub fn encode_role_host(host: &str) -> Vec<u8> {
    let host = host.to_lowercase();
    if host == "%" {
        return vec![1];
    }
    let mut v = Vec::with_capacity(host.len() + 1);
    v.push(b'@');
    v.extend_from_slice(host.as_bytes());
    v
}

/// The host a role's marker holds ([`encode_role_host`]).
pub fn decode_role_host(bytes: &[u8]) -> String {
    match bytes.split_first() {
        Some((b'@', host)) => String::from_utf8_lossy(host).into_owned(),
        _ => "%".into(),
    }
}

/// Storage key for a user's global privilege flag set (`sys::ugrant::<user>`).
/// Holds the fine-grained set of granted privileges so `REVOKE` removes only
/// the named privileges instead of collapsing the account to a coarse tier.
pub fn ugrant_key(user: &str) -> Vec<u8> {
    format!("sys::ugrant::{user}").into_bytes()
}

/// Individual privilege flags. Stored as a bitset so GRANT/REVOKE are set
/// union/difference; the coarse [`Privilege`] tier (what enforcement checks) is
/// derived from the set with [`tier_from_privset`].
pub mod priv_bits {
    pub const SELECT: u32 = 1 << 0;
    pub const INSERT: u32 = 1 << 1;
    pub const UPDATE: u32 = 1 << 2;
    pub const DELETE: u32 = 1 << 3;
    pub const CREATE: u32 = 1 << 4;
    pub const DROP: u32 = 1 << 5;
    pub const ALTER: u32 = 1 << 6;
    pub const INDEX: u32 = 1 << 7;
    pub const TRUNCATE: u32 = 1 << 8;
    pub const REFERENCES: u32 = 1 << 9;
    /// GRANT OPTION / SUPER / ADMIN — the admin marker.
    pub const GRANT_OPTION: u32 = 1 << 10;
    pub const EXECUTE: u32 = 1 << 11;
    pub const CREATE_ROUTINE: u32 = 1 << 12;
    pub const ALTER_ROUTINE: u32 = 1 << 13;

    /// Data- and schema-modifying privileges (map to the `Write` tier).
    pub const WRITE: u32 =
        INSERT | UPDATE | DELETE | CREATE | DROP | ALTER | INDEX | TRUNCATE | REFERENCES;
    /// The privileges on stored procedures and functions. They give no tier:
    /// an account that may call procedures writes nothing by itself.
    pub const ROUTINE: u32 = EXECUTE | CREATE_ROUTINE | ALTER_ROUTINE;
    /// Every privilege on a table (what `ALL PRIVILEGES ON t` grants), and
    /// what `ALL PRIVILEGES` was before the routine privileges.
    pub const TABLE_ALL: u32 = SELECT | WRITE | GRANT_OPTION;
    /// Every privilege (what `ALL PRIVILEGES` grants).
    pub const ALL: u32 = TABLE_ALL | ROUTINE;
    /// The privileges to change what a table is.
    pub const DEFINITION: u32 = CREATE | DROP | ALTER | INDEX | REFERENCES;
    /// Where a set has each of [`DEFINITION`] once more when it was granted by
    /// a version that acts on it ([`super::definition_privset`]).
    pub const DEFINITION_SHIFT: u32 = 16;
    /// No privilege: the set was written by a version that knows the routine
    /// privileges. Without it, [`TABLE_ALL`] is that version's `ALL`.
    pub const KNOWS_ROUTINES: u32 = 1 << 31;
}

/// Map granted SQL action names to a privilege flag set (parallel to
/// [`privilege_from_actions`], but preserving the individual privileges).
pub fn privset_from_actions<I, S>(actions: I) -> u32
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    use priv_bits::*;
    let mut bits = 0u32;
    for a in actions {
        bits |= match a.as_ref().to_ascii_uppercase().as_str() {
            "ALL" | "ALL PRIVILEGES" => ALL,
            "GRANT" | "GRANT OPTION" | "SUPER" | "ADMIN" => GRANT_OPTION,
            "EXECUTE" => EXECUTE,
            "CREATE ROUTINE" => CREATE_ROUTINE,
            "ALTER ROUTINE" => ALTER_ROUTINE,
            "SELECT" => SELECT,
            "INSERT" => INSERT,
            "UPDATE" => UPDATE,
            "DELETE" => DELETE,
            "CREATE" => CREATE,
            "DROP" => DROP,
            "ALTER" => ALTER,
            "INDEX" => INDEX,
            "TRUNCATE" => TRUNCATE,
            "REFERENCES" => REFERENCES,
            "WRITE" => WRITE,
            _ => 0, // SELECT-level: USAGE, CONNECT, ...
        };
    }
    bits
}

/// Derive the coarse enforcement tier from a privilege flag set. Consistent
/// with [`privilege_from_actions`]: any admin marker => Admin, any write
/// privilege => Write, else Read.
pub fn tier_from_privset(bits: u32) -> Privilege {
    if bits & priv_bits::GRANT_OPTION != 0 {
        Privilege::Admin
    } else if bits & priv_bits::WRITE != 0 {
        Privilege::Write
    } else {
        Privilege::Read
    }
}

/// Expand a coarse tier into a flag set (used to migrate accounts created
/// before per-privilege tracking, which only stored a tier).
pub fn privset_from_tier(p: Privilege) -> u32 {
    match p {
        Privilege::Read => priv_bits::SELECT,
        Privilege::Write => priv_bits::SELECT | priv_bits::WRITE,
        Privilege::Admin => priv_bits::ALL,
    }
}

/// Encode a privilege flag set (4-byte little-endian).
pub fn encode_privset(bits: u32) -> Vec<u8> {
    bits.to_le_bytes().to_vec()
}

/// A stored flag set after `named` was granted, or revoked.
pub fn change_privset(stored: u32, named: u32, grant: bool) -> u32 {
    let named = named | (named & priv_bits::DEFINITION) << priv_bits::DEFINITION_SHIFT;
    if grant {
        stored | named
    } else {
        stored & !named
    }
}

/// The set `bytes` holds, with those privileges of [`priv_bits::DEFINITION`]
/// alone that were granted as such. Before 1.13.44 they gave nothing, and
/// `GRANT CREATE VIEW`, `CREATE TEMPORARY TABLES` and `DROP ROLE` were stored
/// as CREATE and DROP: an upgrade must not give those accounts the right to
/// create and drop tables.
pub fn definition_privset(bytes: &[u8]) -> u32 {
    let stored = raw_privset(bytes);
    let granted = stored >> priv_bits::DEFINITION_SHIFT & priv_bits::DEFINITION;
    decode_privset(bytes) & !priv_bits::DEFINITION | granted
}

/// Decode a privilege flag set; malformed input decodes as empty.
pub fn decode_privset(bytes: &[u8]) -> u32 {
    raw_privset(bytes) & !(priv_bits::DEFINITION << priv_bits::DEFINITION_SHIFT)
}

/// The set as it is stored, for [`change_privset`].
pub fn raw_privset(bytes: &[u8]) -> u32 {
    match bytes.try_into() {
        Ok(b) => u32::from_le_bytes(b),
        Err(_) => 0,
    }
}

/// A global privilege flag set as it was stored: `ALL PRIVILEGES` granted
/// before there were routine privileges has them now.
pub fn decode_global_privset(bytes: &[u8]) -> u32 {
    use priv_bits::*;
    let bits = decode_privset(bytes);
    if bits & KNOWS_ROUTINES == 0 && bits & TABLE_ALL == TABLE_ALL {
        bits | ROUTINE
    } else {
        bits & !KNOWS_ROUTINES
    }
}

/// Encode a global privilege flag set ([`decode_global_privset`]).
pub fn encode_global_privset(bits: u32) -> Vec<u8> {
    encode_privset(bits | priv_bits::KNOWS_ROUTINES)
}

/// Whether a routine is a procedure or a function: each kind has its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoutineKind {
    Procedure,
    Function,
}

impl RoutineKind {
    /// `PROCEDURE` or `FUNCTION`.
    pub fn name(self) -> &'static str {
        match self {
            RoutineKind::Procedure => "PROCEDURE",
            RoutineKind::Function => "FUNCTION",
        }
    }
}

/// Key prefix for one account's grants on single routines. After it comes
/// `p::` or `f::` and the routine's name in lower case; the value is a
/// privilege flag set. Versions that predate it do not read it.
pub fn routine_grant_prefix(user: &str) -> Vec<u8> {
    [ROUTINE_GRANT_PREFIX, user.as_bytes(), b"::"].concat()
}

/// The prefix of every [`routine_grant_prefix`].
pub const ROUTINE_GRANT_PREFIX: &[u8] = b"sys::rgrant::";

/// What [`routine_grant_key`] ends in for one routine, whoever holds the
/// grant.
pub fn routine_grant_suffix(kind: RoutineKind, routine: &str) -> Vec<u8> {
    let kind = match kind {
        RoutineKind::Procedure => 'p',
        RoutineKind::Function => 'f',
    };
    format!("{kind}::{}", routine.to_ascii_lowercase()).into_bytes()
}

/// Storage key for a user's grant on one routine.
pub fn routine_grant_key(user: &str, kind: RoutineKind, routine: &str) -> Vec<u8> {
    [
        routine_grant_prefix(user),
        routine_grant_suffix(kind, routine),
    ]
    .concat()
}

/// Human-readable, comma-separated privilege list for a flag set (for
/// `SHOW GRANTS`). Returns `"ALL PRIVILEGES"` when every privilege is set,
/// `"USAGE"` when none.
pub fn privset_to_names(bits: u32) -> String {
    names_unless_all(bits, priv_bits::ALL)
}

/// [`privset_to_names`] for the set held on a table, which has no routine
/// privileges.
pub fn table_privset_to_names(bits: u32) -> String {
    names_unless_all(bits, priv_bits::TABLE_ALL)
}

fn names_unless_all(bits: u32, all: u32) -> String {
    use priv_bits::*;
    if bits & all == all {
        return "ALL PRIVILEGES".into();
    }
    let mut parts = Vec::new();
    for (bit, name) in [
        (SELECT, "SELECT"),
        (INSERT, "INSERT"),
        (UPDATE, "UPDATE"),
        (DELETE, "DELETE"),
        (CREATE, "CREATE"),
        (DROP, "DROP"),
        (ALTER, "ALTER"),
        (INDEX, "INDEX"),
        (TRUNCATE, "TRUNCATE"),
        (REFERENCES, "REFERENCES"),
        (EXECUTE, "EXECUTE"),
        (CREATE_ROUTINE, "CREATE ROUTINE"),
        (ALTER_ROUTINE, "ALTER ROUTINE"),
        (GRANT_OPTION, "GRANT OPTION"),
    ] {
        if bits & bit != 0 {
            parts.push(name);
        }
    }
    if parts.is_empty() {
        "USAGE".into()
    } else {
        parts.join(", ")
    }
}

/// The privileges in a flag set one by one, in MySQL's order, as the
/// `information_schema` privilege views list them: `GRANT OPTION` is no
/// privilege there, but `IS_GRANTABLE`. Every one [`privset_to_names`] stands
/// for.
pub fn privset_privileges(bits: u32) -> Vec<&'static str> {
    use priv_bits::*;
    [
        (SELECT, "SELECT"),
        (INSERT, "INSERT"),
        (UPDATE, "UPDATE"),
        (DELETE, "DELETE"),
        (CREATE, "CREATE"),
        (DROP, "DROP"),
        (REFERENCES, "REFERENCES"),
        (INDEX, "INDEX"),
        (ALTER, "ALTER"),
        (EXECUTE, "EXECUTE"),
        (CREATE_ROUTINE, "CREATE ROUTINE"),
        (ALTER_ROUTINE, "ALTER ROUTINE"),
        // ElyraSQL's own.
        (TRUNCATE, "TRUNCATE"),
    ]
    .into_iter()
    .filter(|(bit, _)| bits & bit != 0)
    .map(|(_, name)| name)
    .collect()
}

/// Storage key for a user's grant on a specific table.
pub fn table_grant_key(user: &str, table: &str) -> Vec<u8> {
    let mut k = table_grant_prefix(user);
    k.extend_from_slice(table.to_ascii_lowercase().as_bytes());
    k
}

/// Encode a privilege level as a single byte.
pub fn encode_privilege(p: Privilege) -> Vec<u8> {
    vec![match p {
        Privilege::Read => 0,
        Privilege::Write => 1,
        Privilege::Admin => 2,
    }]
}

/// Decode a privilege level from a single byte.
pub fn decode_privilege(bytes: &[u8]) -> Option<Privilege> {
    match bytes.first()? {
        0 => Some(Privilege::Read),
        1 => Some(Privilege::Write),
        2 => Some(Privilege::Admin),
        _ => None,
    }
}

/// `SHA1(SHA1(password))`.
pub fn password_digest(password: &[u8]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out.copy_from_slice(&Sha1::digest(Sha1::digest(password)));
    out
}

/// Serialize a record for storage.
pub fn encode_user(rec: &UserRecord) -> Vec<u8> {
    bincode::serialize(rec).expect("UserRecord serializes")
}

/// Deserialize a stored record.
pub fn decode_user(bytes: &[u8]) -> Option<UserRecord> {
    bincode::deserialize(bytes).ok()
}

/// Map a set of granted SQL action names (upper-cased, e.g. `SELECT`,
/// `INSERT`, `ALL`) to a coarse privilege level. `ALL`/`GRANT OPTION`/`SUPER`
/// grant Admin; any data- or schema-modifying action grants at least Write;
/// otherwise Read.
pub fn privilege_from_actions<I, S>(actions: I) -> Privilege
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut level = Privilege::Read;
    for a in actions {
        let a = a.as_ref().to_ascii_uppercase();
        let this = match a.as_str() {
            "ALL" | "ALL PRIVILEGES" | "GRANT" | "GRANT OPTION" | "SUPER" | "ADMIN" => {
                Privilege::Admin
            }
            "INSERT" | "UPDATE" | "DELETE" | "CREATE" | "DROP" | "ALTER" | "INDEX" | "TRUNCATE"
            | "REFERENCES" | "WRITE" => Privilege::Write,
            _ => Privilege::Read, // SELECT, USAGE, CONNECT, ...
        };
        if this > level {
            level = this;
        }
    }
    level
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host of the account a login as `user` from `client` uses, among
    /// accounts named `user` at `hosts`.
    fn picked(user: &str, hosts: &[&str], client: &str) -> Option<String> {
        let accounts: Vec<(String, String)> = hosts
            .iter()
            .map(|h| (user.to_string(), h.to_string()))
            .collect();
        pick_login(&accounts, user, &ClientHost::parse(client)).map(|i| accounts[i].1.clone())
    }

    /// Which account a TCP login from `127.0.0.1` uses, as measured on MySQL
    /// 8.4.3 with each set of accounts (`CURRENT_USER()` after the login).
    #[test]
    fn a_login_uses_the_account_mysql_picks() {
        for (hosts, expected) in [
            (&["localhost", "%"][..], Some("localhost")),
            (&["%", "127.0.0.%", "127.%"], Some("127.0.0.%")),
            (&["%", "127.0.0.1", "localhost"], Some("127.0.0.1")),
            (&["%", ""], Some("%")),
            (&["", "127.0.0._"], Some("127.0.0._")),
            (&["127.0.0.%", "local%"], Some("127.0.0.%")),
            // Host bits outside the mask: no netmask, so no match.
            (&["%", "127.0.0.1/255.255.255.0"], Some("%")),
            (&["127.0.0.1"], Some("127.0.0.1")),
            (&["localhost"], Some("localhost")),
            (&["192.168.%", "10.0.0.1", "example.com"], None),
            (
                &["127.0.0.0/255.0.0.0", "127.0.0.1", "localhost"],
                Some("127.0.0.1"),
            ),
            (&["127.0.0.0/24", "%"], Some("127.0.0.0/24")),
            (
                &["127.0.0.0/255.0.0.0", "127.0.0.0/255.255.255.0"],
                Some("127.0.0.0/255.255.255.0"),
            ),
            (&["10.0.0.0/255.0.0.0", "%"], Some("%")),
            (&["127.0.0.%", "127.0.0.1"], Some("127.0.0.1")),
            (&["localhos_", "%"], Some("localhos_")),
            (
                &["localhost", "127.0.0.0/255.0.0.0"],
                Some("127.0.0.0/255.0.0.0"),
            ),
            (
                &["127.0.0.%", "127.0.0.0/255.0.0.0"],
                Some("127.0.0.0/255.0.0.0"),
            ),
            (&["127.0.0.1", "127.0.0.1/32"], Some("127.0.0.1")),
            (&["localhost", "127.0.0.1"], Some("127.0.0.1")),
        ] {
            assert_eq!(
                picked("u", hosts, "127.0.0.1").as_deref(),
                expected,
                "{hosts:?}"
            );
        }
    }

    /// A client that is not on the loopback has no name: `localhost` and
    /// name patterns match only a loopback client, as MySQL resolves it.
    #[test]
    fn only_a_loopback_client_is_localhost() {
        assert_eq!(picked("u", &["localhost"], "10.1.2.3"), None);
        assert_eq!(
            picked("u", &["localhost"], "::1").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            picked("u", &["localhost"], "::ffff:127.0.0.1").as_deref(),
            Some("localhost")
        );
        assert_eq!(
            picked("u", &["10.1.%", "%"], "::ffff:10.1.2.3").as_deref(),
            Some("10.1.%")
        );
        assert_eq!(picked("u", &["%.example.com"], "10.1.2.3"), None);
        assert_eq!(ClientHost::parse("127.0.0.1").shown(), "localhost");
        assert_eq!(ClientHost::parse("10.1.2.3").shown(), "10.1.2.3");
    }

    /// An anonymous account sorts after a named one at the same host, and
    /// before a named one at a less specific host, as MySQL orders them (the
    /// login refuses it; see the server's `Auth`).
    #[test]
    fn an_anonymous_account_sorts_after_a_named_one_at_its_host() {
        let accounts = vec![
            ("u".to_string(), "%".to_string()),
            (String::new(), "localhost".to_string()),
            ("u".to_string(), "localhost".to_string()),
        ];
        let client = ClientHost::parse("127.0.0.1");
        assert_eq!(pick_login(&accounts, "u", &client), Some(2));
        assert_eq!(pick_login(&accounts[..2], "u", &client), Some(1));
        assert_eq!(pick_login(&accounts[..1], "v", &client), None);
    }

    #[test]
    fn host_patterns_match_as_mysql_compares_them() {
        let local = ClientHost::parse("127.0.0.1");
        for (host, matches) in [
            ("%", true),
            ("", true),
            ("LOCALHOST", true),
            ("local%", true),
            ("l_calhost", true),
            ("127.0.0._", true),
            ("127.0.0.1_", false),
            ("127.0.0.10", false),
            ("12%1", true),
            ("%%%%%%%%%%%%x", false),
            ("127\\.0.0.1", true),
            ("127.0.0\\_1", false),
            ("127.0.0.0/8", true),
            ("127.0.0.0/7", false),
            ("127.0.0.0/33", false),
            ("::1", false),
        ] {
            assert_eq!(host_matches(host, &local), matches, "{host}");
        }
    }

    #[test]
    fn account_ids_keep_name_and_host_apart() {
        assert_eq!(account_id("u", "%"), "u");
        let id = account_id("u", "::1");
        assert!(!id.contains("::"));
        assert_eq!((id_name(&id), id_host(&id).as_str()), ("u", "::1"));
        assert_eq!((id_name("u"), id_host("u").as_str()), ("u", "%"));
        assert_ne!(account_id("u", "localhost"), account_id("u", "%"));
        assert!(!valid_account_part("a\0b"));
        assert!(!valid_account_part("a\u{1}b"));
        assert!(valid_account_part("a@b:c"));
    }

    #[test]
    fn actions_map_to_levels() {
        assert_eq!(privilege_from_actions(["SELECT"]), Privilege::Read);
        assert_eq!(privilege_from_actions(["USAGE"]), Privilege::Read);
        assert_eq!(
            privilege_from_actions(["SELECT", "INSERT"]),
            Privilege::Write
        );
        assert_eq!(privilege_from_actions(["CREATE"]), Privilege::Write);
        assert_eq!(privilege_from_actions(["ALL"]), Privilege::Admin);
        assert_eq!(
            privilege_from_actions(["SELECT", "GRANT OPTION"]),
            Privilege::Admin
        );
    }

    #[test]
    fn revoke_removes_only_named_privilege() {
        use priv_bits::*;
        // An admin (ALL) who has INSERT revoked keeps admin — the old model
        // collapsed the whole account to Read here.
        let admin = privset_from_actions(["ALL"]);
        let after = admin & !privset_from_actions(["INSERT"]);
        assert_eq!(tier_from_privset(after), Privilege::Admin);
        assert_eq!(after & INSERT, 0);

        // A user with INSERT+UPDATE who loses INSERT still has UPDATE (Write),
        // rather than being reset to Read.
        let w = privset_from_actions(["INSERT", "UPDATE"]);
        let after = w & !privset_from_actions(["INSERT"]);
        assert_eq!(tier_from_privset(after), Privilege::Write);
        assert_eq!(after & UPDATE, UPDATE);
        assert_eq!(after & INSERT, 0);

        // Revoking the last write privilege drops to Read.
        let after = after & !privset_from_actions(["UPDATE"]);
        assert_eq!(tier_from_privset(after), Privilege::Read);

        // Legacy migration + encode round-trip.
        assert_eq!(
            tier_from_privset(privset_from_tier(Privilege::Admin)),
            Privilege::Admin
        );
        assert_eq!(decode_privset(&encode_privset(admin)), admin);
    }

    #[test]
    fn user_record_roundtrips() {
        let rec = UserRecord {
            digest: password_digest(b"hunter2"),
            privilege: Privilege::Write,
        };
        let back = decode_user(&encode_user(&rec)).unwrap();
        assert_eq!(back.digest, rec.digest);
        assert_eq!(back.privilege, Privilege::Write);
        assert_ne!(rec.digest, password_digest(b"other"));
    }
}
