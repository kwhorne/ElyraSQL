//! Functions of addresses, UUIDs, dates and times, numbers and pseudo-random
//! numbers.
//!
//! Every expected line is one MySQL 8.4.3 gave for the same statements in the
//! same order: a row with its values between tabs, or its error.

use super::stored_program_tests::check;

#[tokio::test]
async fn addresses() {
    check(&[
        ("SELECT INET_ATON('1.2.3.4'), INET_ATON('127.1'), INET_ATON('1.2.3.256'), INET_ATON(NULL), INET_NTOA(16909060), INET_NTOA(-1), INET_NTOA(4294967296)", &["16909060\t2130706433\tNULL\tNULL\t1.2.3.4\tNULL\tNULL"]),
        ("SELECT HEX(INET6_ATON('fdfe::5a55:caff:fefa:9089')), HEX(INET6_ATON('1.2.3.4')), INET6_ATON('x'), INET6_NTOA(INET6_ATON('::ffff:1.2.3.4')), INET6_NTOA(INET6_ATON('1:0:0:2::3')), INET6_NTOA(x'01020304'), INET6_NTOA('ab')", &["FDFE0000000000005A55CAFFFEFA9089\t01020304\tNULL\t::ffff:1.2.3.4\t1:0:0:2::3\t1.2.3.4\tNULL"]),
        ("SELECT IS_IPV4('1.2.3.4'), IS_IPV4('1.2.3'), IS_IPV4(NULL), IS_IPV6('::1'), IS_IPV6('1.2.3.4'), IS_IPV4_COMPAT(INET6_ATON('::1.2.3.4')), IS_IPV4_MAPPED(INET6_ATON('::ffff:1.2.3.4')), IS_IPV4_MAPPED(INET6_ATON('::1')), IS_IPV4_COMPAT(NULL)", &["1\t0\tNULL\t1\t0\t1\t1\t0\tNULL"]),
    ])
    .await;
}

#[tokio::test]
async fn uuids() {
    check(&[
        ("SELECT HEX(UUID_TO_BIN('6ccd780c-baba-1026-9564-5b8c656024db')), HEX(UUID_TO_BIN('6ccd780c-baba-1026-9564-5b8c656024db',1)), HEX(UUID_TO_BIN('{6ccd780cbaba102695645b8c656024db}')), UUID_TO_BIN(NULL)", &["ERROR 1411 (HY000): Incorrect string value: '{6ccd780cbaba102695645b8c656024db}' for function uuid_to_bin"]),
        ("SELECT BIN_TO_UUID(x'6ccd780cbaba102695645b8c656024db'), BIN_TO_UUID(x'1026baba6ccd780c95645b8c656024db',1), BIN_TO_UUID(NULL), IS_UUID('6ccd780c-baba-1026-9564-5b8c656024db'), IS_UUID('x'), IS_UUID(NULL)", &["6ccd780c-baba-1026-9564-5b8c656024db\t6ccd780c-baba-1026-9564-5b8c656024db\tNULL\t1\t0\tNULL"]),
        ("SELECT UUID_TO_BIN('x')", &["ERROR 1411 (HY000): Incorrect string value: 'x' for function uuid_to_bin"]),
        ("SELECT BIN_TO_UUID('x')", &["ERROR 1411 (HY000): Incorrect string value: 'x' for function bin_to_uuid"]),
    ])
    .await;
}

#[tokio::test]
async fn dates_and_times() {
    check(&[
        ("SELECT MAKETIME(12,15,30), MAKETIME(-1,2,3), MAKETIME(1,60,0), CONCAT(MAKETIME(1,2,3.45)), MAKETIME(NULL,1,1), MAKETIME(839,0,0)", &["12:15:30\t-01:02:03\tNULL\t01:02:03.45\tNULL\t838:59:59"]),
        ("SELECT PERIOD_ADD(202401,2), PERIOD_ADD(9912,1), PERIOD_ADD(202401,-13), PERIOD_ADD(NULL,1), PERIOD_DIFF(202402,202311), PERIOD_DIFF(7001,6912)", &["202403\t200001\t202212\tNULL\t3\t-1199"]),
        ("SELECT PERIOD_ADD(202413,1)", &["ERROR 1210 (HY000): Incorrect arguments to period_add"]),
        ("SELECT UNIX_TIMESTAMP('1970-01-02 00:00:00.25') - UNIX_TIMESTAMP('1970-01-02'), UNIX_TIMESTAMP(NULL), UNIX_TIMESTAMP('1900-01-01')", &["0.25\tNULL\t0"]),
        ("SELECT GET_FORMAT(DATE,'USA'), GET_FORMAT(DATETIME,'ISO'), GET_FORMAT(TIME,'x'), DATE_FORMAT('2024-01-02','%j %U %x-%v %q'), TIME_FORMAT('25:01:02','%H %k %h %i')", &["%m.%d.%Y\t%Y-%m-%d %H:%i:%s\tNULL\t002 00 2024-01 q\t25 25 01 01"]),
        ("SELECT STR_TO_DATE('10:11','%H:%i'), STR_TO_DATE('2024-01-02 3','%Y-%m-%d %H'), STR_TO_DATE('2024-02-30','%Y-%m-%d'), STR_TO_DATE(NULL,'%Y')", &["10:11:00\t2024-01-02 03:00:00\tNULL\tNULL"]),
        ("SELECT CONCAT(SEC_TO_TIME(3661.5)), SEC_TO_TIME(-1), TIME_TO_SEC('01:00:01'), TO_SECONDS('2024-01-01'), FROM_DAYS(738000), TIMEDIFF('10:00','09:00:01'), ADDTIME('1:0:0','0:0:1.5'), CONVERT_TZ('2024-01-01','+00:00','+02:30')", &["01:01:01.5\t-00:00:01\t3601\t63871286400\t2020-07-29\t00:59:59\t01:00:01.500000\t2024-01-01 02:30:00"]),
        ("SELECT DATE'2024-12-31'+0, TIME'10:11:12.6'+0, FORMAT_BYTES(1536), FORMAT_PICO_TIME(1500)", &["20241231\t101112.6\t1.50 KiB\t1.50 ns"]),
        ("SELECT UTC_DATE = DATE(UTC_TIMESTAMP), UTC_TIME = TIME(UTC_TIMESTAMP), UTC_TIMESTAMP(3) >= UTC_TIMESTAMP", &["1\t1\t1"]),
    ])
    .await;
}

#[tokio::test]
async fn numbers() {
    check(&[
        ("SELECT ROUND(2.5), ROUND(-2.5), ROUND(2.5e0), ROUND(1.005,2), ROUND(15,-1), ROUND(1.5,NULL), TRUNCATE(-1.999,1), TRUNCATE(1999,-2), TRUNCATE('1.29',1)", &["3\t-3\t2\t1.01\t20\tNULL\t-1.9\t1900\t1.2"]),
        ("SELECT CEIL(1.2), CEIL(-1.2), FLOOR(-1.5), CEIL(9007199254740993.5), FLOOR('1.5'), FLOOR(1.5e0), 7 DIV 2, 7.5 DIV 2, -7 DIV 2, 1 DIV 0", &["2\t-1\t-2\t9007199254740994\t1\t1\t3\t3\t-3\tNULL"]),
        ("SELECT FORMAT(1234567.891,2), FORMAT(1234.5,0), FORMAT(-0.4,0), FORMAT(NULL,1), FORMAT(12,2,'de_DE'), LOG(2,8), LOG(-1), ROUND(COT(1),12), CRC32('abc')", &["1,234,567.89\t1,235\t0\tNULL\t12,00\t3\tNULL\t0.642092615934\t891568578"]),
    ])
    .await;
}

#[tokio::test]
async fn seeded_random_numbers() {
    check(&[
        ("CREATE TABLE t (id INT PRIMARY KEY, n INT)", &[]),
        (
            "INSERT INTO t VALUES (1,1),(2,2),(3,3),(4,4),(5,5),(6,6)",
            &[],
        ),
        (
            "SELECT id, ROUND(RAND(3),6), ROUND(RAND(n),6) FROM t",
            &[
                "1\t0.90577\t0.405404",
                "2\t0.373079\t0.655587",
                "3\t0.148086\t0.90577",
                "4\t0.621193\t0.155953",
                "5\t0.661707\t0.406136",
                "6\t0.444958\t0.656319",
            ],
        ),
        (
            "SELECT ROUND(RAND(NULL),6), ROUND(RAND(-1),6), ROUND(RAND('7x'),6)",
            &["0.15522\t0.905037\t0.906502"],
        ),
        (
            "SELECT id FROM t ORDER BY RAND(3)",
            &["3", "2", "6", "4", "5", "1"],
        ),
        (
            "SELECT id FROM t WHERE RAND(1) < 0.5",
            &["1", "3", "4", "5"],
        ),
        ("SELECT id FROM t WHERE id = FLOOR(1+RAND(1)*6)", &["6"]),
        (
            "SELECT id FROM t WHERE n BETWEEN FLOOR(1+RAND(1)*6) AND 5",
            &["3", "4", "5"],
        ),
        ("DELETE FROM t WHERE id = FLOOR(1+RAND(1)*6)", &[]),
        ("SELECT GROUP_CONCAT(id) FROM t", &["1,2,3,4,5"]),
    ])
    .await;
}
