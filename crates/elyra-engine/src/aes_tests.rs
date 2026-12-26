//! AES_ENCRYPT, AES_DECRYPT and RANDOM_BYTES. Every expected result is what
//! MySQL 8.4.3 returned for the same statements.

use super::stored_program_tests::check;

/// Every mode MySQL has but CFB1, with a password longer and shorter than its key.
#[tokio::test]
async fn modes() {
    check(&[
        ("SET block_encryption_mode='aes-128-ecb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["53E61674DBCC997DD27BD802A2EB9F22\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["F3B4190653314973B568328F889A161B0CB154389A0B3E389D834AEA0FDF8497\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["B5031BFCFECE28532E7EA6A21CBE7666D216B8AD5090419D2E97D797D5652FB33ED37416857DC5FAA42160FD57CEC889\t1"]),
        ("SET block_encryption_mode='aes-192-ecb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["FD0D5FA9889FC559871BA12AE4973ABA\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["EFC14B2D9BF649D7C51E1CFFA85637FD0CE199CA5F806E4BEBE163552F43F93A\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["D03D58D3B3ED956BB7E6D91893880220DF580777BF7497F8E8ED11525BAF0AD026AF4FF821B9576D5DCF43013FD1521A\t1"]),
        ("SET block_encryption_mode='aes-256-ecb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["450262894A2499BDCF3C9DC237A78E80\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["4629C2AF392D911D36D1C5DDA559507638AEC0B60A91D982244BC3D6F599907D\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["27E6F931B6AD0FD19830BC9FE036E8C896EC555F8C6210BFF0624D3F1CE69DA12A1C8E6EE1A1C6DAFB0ADBDE0EF52E04\t1"]),
        ("SET block_encryption_mode='aes-128-cbc'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["79EFB0496F31D25B5F874628E639B8F3\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["DCD1710152127BF303A5C700F8DDB5687E2BD35682E85539623E096858A1D78B\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["5C50D3407DF864E009F88363A98FE61E8DF359CF1131406D5A8E0EC1C021B1687AF128DD4E4D73119965224A6B1F2646\t1"]),
        ("SET block_encryption_mode='aes-192-cbc'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["AABC95EE420DE6451E697B6D33A33D71\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["86AE613C0704E52FC5AD0D120B0D40CB200E59C4BB776EB91092B0DEF6F0A706\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["97CDE7A992EB18500C05DBB234DA16938A1B7309379D7BE2D6F1A1B0A4823D31FFB41D63EB5BF7530E4E2441CF055508\t1"]),
        ("SET block_encryption_mode='aes-256-cbc'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["C0126B406FFC93D1425FEFAA586E94E5\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["8849D0350CECDA4211E12A337E12484DBD8C46E80D2FA29A0947FD6330EF8B1D\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["4DA1D6E923E6A6ABAB6DFF055160FC872B03FD85212B405DD7A1B1CED0BED4E2C888335F50A63F4AF2B7ABBBA3B03F55\t1"]),
        ("SET block_encryption_mode='aes-128-cfb8'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["FB\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["838D4EF0BCD5CAE9932D0697BCBCAFB1\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["C19B15BF8BAAC6A5061A15A8FDB96F55E0652B8DED897C1B65BFEBA3E6C5F68D32\t1"]),
        ("SET block_encryption_mode='aes-192-cfb8'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["40\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["16DB709A45B3890788437C41A1302EB4\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["3E5E2EF50417573A4632C76C22BAD7EC73FF41A1FDF26A816B410D981EBE8E8B45\t1"]),
        ("SET block_encryption_mode='aes-256-cfb8'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["0E\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["7C8C4826B85368B4B1A384E452195613\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["BC5330C71F2EC5C906188DFFA84F66F9BF80B1195A3F24037FAA720D018FE8A70F\t1"]),
        ("SET block_encryption_mode='aes-128-cfb128'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["FB\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["8350E1DB85E28BB66D5A62DBD7F3CB0F\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["C1D4C2006FA0DA44D4A1838A57B0DA7433972FA63F420DB75AEA1A0EDC9CEC10A6\t1"]),
        ("SET block_encryption_mode='aes-192-cfb128'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["40\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["169E9799FC626FE2C0BDD6D48035D7B4\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["3EB3D82E74B8CAC2DCD18ECF9B25C8380581887158CABFB3562C4766136C4D2DC5\t1"]),
        ("SET block_encryption_mode='aes-256-cfb128'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["0E\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["7C26930A6CAC8A8A4C8AD694A881555B\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["BC7FCAE4B69CD96C6E0AFD76B6C56BB1EFF8BFFCD2FABC292EA7C0714AD03017C1\t1"]),
        ("SET block_encryption_mode='aes-128-ofb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["FB\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["8350E1DB85E28BB66D5A62DBD7F3CB0F\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["C1D4C2006FA0DA44D4A1838A57B0DA7458437BE739520C4409B2CC38F8E8351285\t1"]),
        ("SET block_encryption_mode='aes-192-ofb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["40\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["169E9799FC626FE2C0BDD6D48035D7B4\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["3EB3D82E74B8CAC2DCD18ECF9B25C8381AF9DBE5DD29A3F1B2C594781E230C1663\t1"]),
        ("SET block_encryption_mode='aes-256-ofb'", &[]),
        ("SELECT HEX(AES_ENCRYPT('a','k','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('a','k','fedcba98765432100'),'k','fedcba98765432100'))=HEX('a')", &["0E\t1"]),
        ("SELECT HEX(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT('0123456789abcdef','0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'),'0123456789abcdef0123456789abcdef0123456789','fedcba98765432100'))=HEX('0123456789abcdef')", &["7C26930A6CAC8A8A4C8AD694A881555B\t1"]),
        ("SELECT HEX(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100')), HEX(AES_DECRYPT(AES_ENCRYPT(REPEAT('xyz',11),'','fedcba98765432100'),'','fedcba98765432100'))=HEX(REPEAT('xyz',11))", &["BC7FCAE4B69CD96C6E0AFD76B6C56BB1CC1A709E3B5DB54BE92682F1F4B44A8406\t1"]),
    ])
    .await;
}

/// `block_encryption_mode` takes a name or MySQL's number for it.
#[tokio::test]
async fn variable() {
    check(&[
        ("SELECT @@block_encryption_mode", &["aes-128-ecb"]),
        ("SET block_encryption_mode='AES-256-CBC'", &[]),
        ("SELECT @@block_encryption_mode", &["aes-256-cbc"]),
        ("SET block_encryption_mode=17", &[]),
        ("SELECT @@block_encryption_mode", &["aes-256-ofb"]),
        ("SET block_encryption_mode='aes-128-xyz'", &["ERROR 1231 (42000): Variable 'block_encryption_mode' can't be set to the value of 'aes-128-xyz'"]),
        ("SET block_encryption_mode=NULL", &["ERROR 1231 (42000): Variable 'block_encryption_mode' can't be set to the value of 'NULL'"]),
        ("SET block_encryption_mode=18", &["ERROR 1231 (42000): Variable 'block_encryption_mode' can't be set to the value of '18'"]),
        ("SET block_encryption_mode=1.5", &["ERROR 1232 (42000): Incorrect argument type to variable 'block_encryption_mode'"]),
        ("SELECT @@block_encryption_mode", &["aes-256-ofb"]),
        ("SET block_encryption_mode=DEFAULT", &[]),
        ("SELECT @@block_encryption_mode", &["aes-128-ecb"]),
    ])
    .await;
}

/// The derivations hkdf and pbkdf2_hmac, and what they refuse.
#[tokio::test]
async fn derived_keys() {
    check(&[
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'hkdf'))", &["32C3F31218394082410451D2C9294EB9"]),
        ("SELECT HEX(AES_ENCRYPT('text','key','','hkdf','salt','info'))", &["F05DF38682631C519A6B9D6D46AE177A"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac'))", &["3CE88711504906BFB3A990C55DC0DC5B"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac','salt',2000))", &["C3757B97A505554E1413B15835E21487"]),
        ("SELECT AES_DECRYPT(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac','salt','1500'),'key',NULL,'pbkdf2_hmac','salt','1500')", &["text"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac','salt','999'))", &["ERROR 3236 (HY000): For KDF method pbkdf2_hmac iterations value less than 1000 or more than 65535 is not allowed due to security reasons. Please provide iterations >= 1000 and iterations < 65535"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac','salt','65536'))", &["ERROR 3236 (HY000): For KDF method pbkdf2_hmac iterations value less than 1000 or more than 65535 is not allowed due to security reasons. Please provide iterations >= 1000 and iterations < 65535"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'pbkdf2_hmac','salt',NULL))", &["ERROR 3238 (HY000): KDF option size is invalid, please provide valid size < 6 bytes and not NULL"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'hkdf',NULL))", &["ERROR 3238 (HY000): KDF option size is invalid, please provide valid size < 256 bytes and not NULL"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'hkdf',REPEAT('a',256)))", &["ERROR 3238 (HY000): KDF option size is invalid, please provide valid size < 256 bytes and not NULL"]),
        ("SELECT HEX(AES_ENCRYPT('text','key',NULL,'HKDF'))", &["ERROR 3235 (HY000): KDF method name is not valid. Please use hkdf or pbkdf2_hmac method name"]),
        ("SELECT HEX(AES_ENCRYPT(NULL,'key',NULL,'nope'))", &["NULL"]),
        ("SET block_encryption_mode='aes-256-cbc'", &[]),
        ("SELECT HEX(AES_ENCRYPT('text','key','1234567890123456','hkdf','salt','info'))", &["8EC3809A498FD3573159A00EC7861637"]),
    ])
    .await;
}

/// The vector and the number of arguments; what cannot be decrypted is NULL.
#[tokio::test]
async fn arguments() {
    check(&[
        ("SELECT HEX(AES_ENCRYPT('text','key','iv'))", &["15E36637363712FC2E699B9C95B75393"]),
        ("SHOW WARNINGS", &["Warning\t1618\t<IV> option ignored"]),
        ("SELECT AES_DECRYPT(AES_ENCRYPT('text','key'),'other'), AES_DECRYPT('text','key'), AES_DECRYPT('','key'), AES_ENCRYPT(NULL,'key'), AES_ENCRYPT('text',NULL)", &["NULL\tNULL\tNULL\tNULL\tNULL"]),
        ("SELECT AES_ENCRYPT('text')", &["ERROR 1582 (42000): Incorrect parameter count in the call to native function 'AES_ENCRYPT'"]),
        ("SET block_encryption_mode='aes-128-cbc'", &[]),
        ("SELECT AES_ENCRYPT('text','key')", &["ERROR 1582 (42000): Incorrect parameter count in the call to native function 'aes_encrypt'"]),
        ("SELECT AES_ENCRYPT('text','key','short')", &["ERROR 1882 (HY000): The initialization vector supplied to aes_encrypt is too short. Must be at least 16 bytes long"]),
        ("SELECT AES_DECRYPT('text','key',NULL)", &["ERROR 1882 (HY000): The initialization vector supplied to aes_decrypt is too short. Must be at least 16 bytes long"]),
        ("SELECT HEX(AES_ENCRYPT(1.50,TRUE,'1234567890123456')), HEX(AES_ENCRYPT(b'01000001',x'00FF','1234567890123456'))", &["3918585F749BD87A1B580770646E3DC3\tA3DFFE92905E645442B987A1FB2CF3FE"]),
    ])
    .await;
}

/// Stored and read back, in a prepared statement and in a procedure that sets the mode.
#[tokio::test]
async fn columns() {
    check(&[
        ("CREATE TABLE a (id INT, p VARCHAR(20), e VARBINARY(64))", &[]),
        ("INSERT INTO a VALUES (1,'alpha',AES_ENCRYPT('alpha','k')),(2,NULL,AES_ENCRYPT(NULL,'k')),(3,'æøå',AES_ENCRYPT('æøå','k'))", &[]),
        ("SELECT id, HEX(e), CAST(AES_DECRYPT(e,'k') AS CHAR) FROM a", &["1\t5D87C30463E6446195DA76E6A85B8044\talpha", "2\tNULL\tNULL", "3\tB78F39D2384C7BE523E25FC3DB36961E\tæøå"]),
        ("SELECT id FROM a WHERE e=AES_ENCRYPT('alpha','k')", &["1"]),
        ("SELECT id FROM a WHERE AES_DECRYPT(e,'k')='ALPHA'", &[]),
        ("UPDATE a SET e=AES_ENCRYPT(p,CONCAT('k',id))", &[]),
        ("SELECT id, CAST(AES_DECRYPT(e,CONCAT('k',id)) AS CHAR) FROM a", &["1\talpha", "2\tNULL", "3\tæøå"]),
        ("PREPARE s FROM 'SELECT HEX(AES_ENCRYPT(?,?))'", &[]),
        ("SET @t='t', @k='kk'", &[]),
        ("EXECUTE s USING @t, @k", &["8F22572261DF7D43E5FF5509FDE60837"]),
        ("CREATE PROCEDURE ap() BEGIN SET SESSION block_encryption_mode='aes-256-cbc'; SELECT HEX(AES_ENCRYPT('q','k','1234567890123456')); END", &[]),
        ("CALL ap()", &["3EC15CDC734A6A5AB18A663730D863E7"]),
        ("SELECT @@block_encryption_mode", &["aes-256-cbc"]),
        ("DROP PROCEDURE ap", &[]),
        ("DROP TABLE a", &[]),
        ("SELECT LENGTH(RANDOM_BYTES(16)), RANDOM_BYTES(NULL)", &["16\tNULL"]),
        ("SELECT RANDOM_BYTES(0)", &["ERROR 1690 (22003): length value is out of range in 'random_bytes'"]),
    ])
    .await;
}

/// Texts of many blocks, which the crates work on several at a time, by code of
/// its own: every mode and key derivation, and the digests.
#[tokio::test]
async fn long_texts() {
    check(&[
        ("SET block_encryption_mode='aes-128-ecb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["c94ce092af380e5d1d80a4b37e3437ca\t1"]),
        ("SET block_encryption_mode='aes-192-ecb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["5362834f2db327ebf61da7445cdb24d6\t1"]),
        ("SET block_encryption_mode='aes-256-ecb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["da593419a127af0f2d2dfcf6407ee0cc\t1"]),
        ("SET block_encryption_mode='aes-128-cbc'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["cd45e3adcb86459c5bf04b663b69595e\t1"]),
        ("SET block_encryption_mode='aes-192-cbc'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["fdccc5cc2f4e8875064b70f02dbec920\t1"]),
        ("SET block_encryption_mode='aes-256-cbc'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["5d2729e6565e531e177427ddf3349f78\t1"]),
        ("SET block_encryption_mode='aes-128-cfb8'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["c4a7be25e68ebfe12265c71246f00847\t1"]),
        ("SET block_encryption_mode='aes-192-cfb8'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["ec69c615539dde4b7f9487663ce2014e\t1"]),
        ("SET block_encryption_mode='aes-256-cfb8'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["0fea279ab41d2fbb0102d4a921b4091e\t1"]),
        ("SET block_encryption_mode='aes-128-cfb128'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["9293fd7517b4d9f9683652d7d77fd252\t1"]),
        ("SET block_encryption_mode='aes-192-cfb128'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["854bc2058c9d8357162a1284e84c6f34\t1"]),
        ("SET block_encryption_mode='aes-256-cfb128'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["5fdd1b2173a8339279dc28c32387e9b9\t1"]),
        ("SET block_encryption_mode='aes-128-ofb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["a05ae42b97f467b70a1a5c3e1db9afa0\t1"]),
        ("SET block_encryption_mode='aes-192-ofb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["49a907b8aaa3082b14d6377ce6dc0c16\t1"]),
        ("SET block_encryption_mode='aes-256-ofb'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210')), AES_DECRYPT(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),'a key','fedcba9876543210'),'a key','fedcba9876543210')=CONCAT(REPEAT('0123456789abc',400),'1234567')", &["6c4069d73829084c62c22c0671fb1407\t1"]),
        ("SET block_encryption_mode='aes-256-cbc'", &[]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),REPEAT('key',99),'fedcba9876543210','hkdf','salt','info'))", &["776e3e5f62f483159f77fb98568abb55"]),
        ("SELECT MD5(AES_ENCRYPT(CONCAT(REPEAT('0123456789abc',400),'1234567'),REPEAT('key',99),'fedcba9876543210','pbkdf2_hmac','salt','2000'))", &["8bd5e0d5ac044d637d177530ccb0479b"]),
        ("SELECT AES_DECRYPT(REPEAT('x',5008),'a key','fedcba9876543210') IS NULL", &["1"]),
        ("SELECT AES_DECRYPT(REPEAT('x',5207),'a key','fedcba9876543210') IS NULL", &["1"]),
        ("SELECT AES_DECRYPT('','a key','fedcba9876543210') IS NULL", &["1"]),
        ("SELECT MD5(CONCAT(REPEAT('0123456789abc',400),'1234567')), SHA1(CONCAT(REPEAT('0123456789abc',400),'1234567'))", &["c2e00cb8d76d56927904362d80d36cf2\t8b30a3587acf8af777985ed9593eab098e1a8358"]),
        ("SELECT SHA2(CONCAT(REPEAT('0123456789abc',400),'1234567'),224)", &["d309dd0dea85c5310214a7ec476b8cd611816507889222609c9e7fd8"]),
        ("SELECT SHA2(CONCAT(REPEAT('0123456789abc',400),'1234567'),256)", &["d47c18e05c607ca340e8ed1ccb89d0edae6d8f12b6f7066d77e68b97c5f9c999"]),
        ("SELECT SHA2(CONCAT(REPEAT('0123456789abc',400),'1234567'),384)", &["fe3ccbcca118c9251bfc3b9ac8621db87d3a5b0baf2b18ce14e600f4808ea61e9be884f3d1aeb566f65d7f9870349972"]),
        ("SELECT SHA2(CONCAT(REPEAT('0123456789abc',400),'1234567'),512)", &["b49f60f75e6792fed3ecf2995557c516c548c554b26f4058b02fb37bff46e739b3506d54ed98189a9f4956f9860cf529619baf989588a1a0410aae4c3cd899d9"]),
    ])
    .await;
}
