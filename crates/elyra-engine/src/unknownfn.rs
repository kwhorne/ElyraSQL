//! The error for a function that is not one: MySQL's 1305, `FUNCTION db.f does
//! not exist`, or 1235 for a function MySQL has and ElyraSQL does not, so a
//! client can tell a misspelling from a gap.

use elyra_core::Error;
use sqlparser::ast::ObjectName;

/// The database an unqualified name is in: ElyraSQL has the one.
pub(crate) const DATABASE: &str = "elyra";

/// The functions MySQL 8.4.3 has that ElyraSQL lacks, sorted. Read from the
/// server: the names a call of which is not 1305. Those of the server's own
/// `INFORMATION_SCHEMA` views are left out, as a client cannot call them.
const MYSQL_ONLY: &[&str] = &[
    "acos",
    "aes_decrypt",
    "aes_encrypt",
    "asin",
    "atan",
    "atan2",
    "benchmark",
    "bin_to_uuid",
    "bit_length",
    "compress",
    "cos",
    "cot",
    "export_set",
    "extractvalue",
    "format_bytes",
    "format_pico_time",
    "from_base64",
    "geomcollection",
    "geometrycollection",
    "get_format",
    "get_lock",
    "grouping",
    "gtid_subset",
    "gtid_subtract",
    "icu_version",
    "inet6_aton",
    "inet6_ntoa",
    "inet_aton",
    "inet_ntoa",
    "is_free_lock",
    "is_ipv4",
    "is_ipv4_compat",
    "is_ipv4_mapped",
    "is_ipv6",
    "is_used_lock",
    "is_uuid",
    "json_schema_valid",
    "json_schema_validation_report",
    "json_storage_free",
    "json_storage_size",
    "json_table",
    "linestring",
    "load_file",
    "make_set",
    "maketime",
    "master_pos_wait",
    "mbrcontains",
    "mbrcoveredby",
    "mbrcovers",
    "mbrdisjoint",
    "mbrequals",
    "mbrintersects",
    "mbroverlaps",
    "mbrtouches",
    "mbrwithin",
    "multilinestring",
    "multipoint",
    "multipolygon",
    "name_const",
    "password",
    "period_add",
    "period_diff",
    "polygon",
    "ps_current_thread_id",
    "ps_thread_id",
    "quote",
    "random_bytes",
    "regexp_instr",
    "regexp_like",
    "release_all_locks",
    "release_lock",
    "roles_graphml",
    "sin",
    "sleep",
    "source_pos_wait",
    "st_area",
    "st_asbinary",
    "st_asgeojson",
    "st_aswkb",
    "st_buffer",
    "st_buffer_strategy",
    "st_centroid",
    "st_collect",
    "st_contains",
    "st_convexhull",
    "st_crosses",
    "st_difference",
    "st_dimension",
    "st_disjoint",
    "st_distance_sphere",
    "st_endpoint",
    "st_envelope",
    "st_equals",
    "st_exteriorring",
    "st_frechetdistance",
    "st_geohash",
    "st_geomcollfromtext",
    "st_geomcollfromtxt",
    "st_geomcollfromwkb",
    "st_geometrycollectionfromtext",
    "st_geometrycollectionfromwkb",
    "st_geometryfromwkb",
    "st_geometryn",
    "st_geometrytype",
    "st_geomfromgeojson",
    "st_geomfromwkb",
    "st_hausdorffdistance",
    "st_interiorringn",
    "st_intersection",
    "st_intersects",
    "st_isclosed",
    "st_isempty",
    "st_issimple",
    "st_isvalid",
    "st_latfromgeohash",
    "st_latitude",
    "st_length",
    "st_linefromtext",
    "st_linefromwkb",
    "st_lineinterpolatepoint",
    "st_lineinterpolatepoints",
    "st_linestringfromtext",
    "st_linestringfromwkb",
    "st_longfromgeohash",
    "st_longitude",
    "st_makeenvelope",
    "st_mlinefromtext",
    "st_mlinefromwkb",
    "st_mpointfromtext",
    "st_mpointfromwkb",
    "st_mpolyfromtext",
    "st_mpolyfromwkb",
    "st_multilinestringfromtext",
    "st_multilinestringfromwkb",
    "st_multipointfromtext",
    "st_multipointfromwkb",
    "st_multipolygonfromtext",
    "st_multipolygonfromwkb",
    "st_numgeometries",
    "st_numinteriorring",
    "st_numinteriorrings",
    "st_numpoints",
    "st_overlaps",
    "st_pointatdistance",
    "st_pointfromgeohash",
    "st_pointfromwkb",
    "st_pointn",
    "st_polyfromtext",
    "st_polyfromwkb",
    "st_polygonfromtext",
    "st_polygonfromwkb",
    "st_simplify",
    "st_srid",
    "st_startpoint",
    "st_swapxy",
    "st_symdifference",
    "st_touches",
    "st_transform",
    "st_union",
    "st_validate",
    "st_within",
    "statement_digest",
    "statement_digest_text",
    "tan",
    "time_format",
    "to_base64",
    "uncompress",
    "uncompressed_length",
    "updatexml",
    "uuid_short",
    "uuid_to_bin",
    "validate_password_strength",
    "wait_for_executed_gtid_set",
    "weekofyear",
    "weight_string",
];

/// What MySQL's grammar, not its list of functions, takes a call of, and
/// ElyraSQL does not where it comes here: a window function has its places
/// (not over a join), `VALUES(c)` its clause.
const GRAMMAR_ONLY: &[&str] = &[
    "cume_dist",
    "default",
    "dense_rank",
    "first_value",
    "lag",
    "last_value",
    "lead",
    "nth_value",
    "ntile",
    "percent_rank",
    "rank",
    "row",
    "row_number",
    "values",
];

/// The error for a call of `name`, which is no function here.
pub(crate) fn error(name: &ObjectName) -> Error {
    let Some(function) = name.0.last() else {
        return Error::Unsupported("a function without a name".into());
    };
    let lower = function.value.to_ascii_lowercase();
    if name.0.len() == 1 {
        let upper = lower.to_ascii_uppercase();
        if MYSQL_ONLY.binary_search(&lower.as_str()).is_ok() {
            return Error::Unsupported(format!("the function {upper}()"));
        }
        if GRAMMAR_ONLY.contains(&lower.as_str()) {
            return Error::Unsupported(format!("{upper}() here"));
        }
    }
    // A name with its database in one: see `storedfn::name_calls`.
    if name.0.len() == 1 && function.value.contains('.') {
        return Error::RoutineMissing("FUNCTION", function.value.clone());
    }
    let database = match name.0.as_slice() {
        [.., database, _] => database.value.as_str(),
        _ => DATABASE,
    };
    Error::RoutineMissing("FUNCTION", format!("{database}.{}", function.value))
}

#[cfg(test)]
mod tests {
    use super::MYSQL_ONLY;

    /// Sorted, as the search needs, and without a function that has been
    /// implemented since.
    #[test]
    fn the_list_is_of_functions_elyrasql_lacks() {
        assert!(MYSQL_ONLY.windows(2).all(|pair| pair[0] < pair[1]));
        for name in MYSQL_ONLY {
            assert!(
                !crate::predicate::scalar_function_supported(name),
                "{name} is supported"
            );
        }
    }
}
