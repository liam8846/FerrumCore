use sha2::{Digest, Sha256};

use crate::{MigrationError, MigrationMode, Revision};

pub(super) fn validate_sql(sql: &str, mode: MigrationMode) -> Result<(), MigrationError> {
    if sql.len() > 65_536 {
        return Err(MigrationError::Capacity);
    }
    let stripped = strip_comment_lines(sql);
    let body = stripped.trim();
    let single = body.strip_suffix(';').unwrap_or(body);
    if single.contains('\0') || contains_restricted_keyword(single, mode) {
        return Err(MigrationError::Unsupported);
    }
    let (outer, has_dollar_quotes) = strip_dollar_quotes(single)?;
    if outer.contains([';', '\0'])
        || outer.contains("--")
        || outer.contains("/*")
        || contains_top_level_begin(&outer)
    {
        return Err(MigrationError::Unsupported);
    }
    if has_dollar_quotes && (mode != MigrationMode::Transactional || !is_create_function(&outer)) {
        return Err(MigrationError::Unsupported);
    }
    let valid = match mode {
        MigrationMode::Transactional => valid_transactional(&outer),
        MigrationMode::NonTransactional => valid_non_transactional(&outer),
    };
    if !valid {
        return Err(MigrationError::Unsupported);
    }
    Ok(())
}

pub(super) fn compute_checksum<'a>(
    mode: MigrationMode,
    revision: &'a Revision,
    dependencies: impl Iterator<Item = &'a Revision>,
    sql: &str,
) -> [u8; 32] {
    let mut digest = Sha256::new();
    let tag: &[u8] = match mode {
        MigrationMode::Transactional => b"ferrum-migration-v1\0",
        MigrationMode::NonTransactional => b"ferrum-migration-v1-nontx\0",
    };
    digest.update(tag);
    for key in std::iter::once(revision).chain(dependencies) {
        digest.update(key.module().as_str().as_bytes());
        digest.update([0]);
        digest.update(key.version().to_be_bytes());
    }
    digest.update([0]);
    digest.update(sql.as_bytes());
    digest.finalize().into()
}

fn strip_comment_lines(sql: &str) -> String {
    sql.lines()
        .filter(|line| !line.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn valid_transactional(single: &str) -> bool {
    let mut words = single.split_ascii_whitespace();
    let (first, second, third) = (words.next(), words.next(), words.next());
    match (first, second, third) {
        (Some("CREATE"), Some("OR"), Some("REPLACE")) => {
            matches!(words.next(), Some("FUNCTION" | "VIEW")) && words.next().is_some()
        }
        (
            Some("CREATE"),
            Some(
                "SCHEMA" | "TABLE" | "INDEX" | "VIEW" | "TYPE" | "POLICY" | "FUNCTION" | "TRIGGER",
            ),
            Some(name),
        ) => !name.eq_ignore_ascii_case("CONCURRENTLY"),
        (Some("CREATE"), Some("UNIQUE"), Some("INDEX")) => words
            .next()
            .is_some_and(|name| !name.eq_ignore_ascii_case("CONCURRENTLY")),
        (Some("ALTER"), Some("TABLE" | "INDEX" | "SCHEMA" | "TYPE" | "POLICY"), Some(_)) => true,
        (
            Some("DROP"),
            Some("TABLE" | "INDEX" | "VIEW" | "TYPE" | "POLICY" | "FUNCTION" | "TRIGGER"),
            Some(name),
        ) => !name.eq_ignore_ascii_case("CONCURRENTLY"),
        (Some("GRANT" | "REVOKE"), Some(_), Some(_)) => true,
        _ => false,
    }
}

fn is_create_function(outer: &str) -> bool {
    let mut words = outer.split_ascii_whitespace();
    match (words.next(), words.next(), words.next()) {
        (Some("CREATE"), Some("FUNCTION"), Some(_)) => true,
        (Some("CREATE"), Some("OR"), Some("REPLACE")) => {
            words.next() == Some("FUNCTION") && words.next().is_some()
        }
        _ => false,
    }
}

fn strip_dollar_quotes(sql: &str) -> Result<(String, bool), MigrationError> {
    let bytes = sql.as_bytes();
    let mut outer = String::with_capacity(sql.len());
    let mut pos = 0usize;
    let mut has_dollar = false;
    while pos < bytes.len() {
        let rest = bytes.get(pos..).ok_or(MigrationError::Unsupported)?;
        if rest.first() == Some(&b'\'') {
            let end = advance_single_quote(sql, pos);
            outer.push_str(sql.get(pos..end).ok_or(MigrationError::Unsupported)?);
            pos = end;
            continue;
        }
        if let Some(tag) = dollar_tag(rest) {
            let search = pos + tag.len();
            let tail = bytes.get(search..).ok_or(MigrationError::Unsupported)?;
            let rel = tail
                .windows(tag.len())
                .position(|window| window == tag)
                .ok_or(MigrationError::Unsupported)?;
            outer.push_str("''");
            pos = search + rel + tag.len();
            has_dollar = true;
            continue;
        }
        let ch = sql
            .get(pos..)
            .and_then(|s| s.chars().next())
            .ok_or(MigrationError::Unsupported)?;
        outer.push(ch);
        pos += ch.len_utf8();
    }
    Ok((outer, has_dollar))
}

fn advance_single_quote(sql: &str, start: usize) -> usize {
    let mut pos = start + 1;
    let bytes = sql.as_bytes();
    while let Some(&byte) = bytes.get(pos) {
        pos += 1;
        if byte == b'\'' {
            if bytes.get(pos) == Some(&b'\'') {
                pos += 1;
            } else {
                break;
            }
        }
    }
    pos
}

fn dollar_tag(rest: &[u8]) -> Option<&[u8]> {
    if rest.first() != Some(&b'$') {
        return None;
    }
    if rest.get(1) == Some(&b'$') {
        return rest.get(..2);
    }
    let tail = rest.get(1..)?;
    let first = *tail.first()?;
    if !first.is_ascii_alphabetic() && first != b'_' {
        return None;
    }
    for (len, &byte) in (1usize..).zip(tail.get(1..)?.iter()) {
        if byte == b'$' {
            return rest.get(..len + 2);
        }
        if len >= 32 || (!byte.is_ascii_alphanumeric() && byte != b'_') {
            return None;
        }
    }
    None
}

fn contains_top_level_begin(outer: &str) -> bool {
    outer
        .to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| word == "BEGIN")
}

fn valid_non_transactional(single: &str) -> bool {
    let mut words = single.split_ascii_whitespace();
    let (first, second, third) = (words.next(), words.next(), words.next());
    match (first, second, third) {
        (Some("CREATE"), Some("INDEX"), Some(kind)) => {
            kind.eq_ignore_ascii_case("CONCURRENTLY") && words.next().is_some()
        }
        (Some("CREATE"), Some("UNIQUE"), Some("INDEX")) => {
            words
                .next()
                .is_some_and(|kind| kind.eq_ignore_ascii_case("CONCURRENTLY"))
                && words.next().is_some()
        }
        (Some("DROP"), Some("INDEX"), Some(kind)) => {
            kind.eq_ignore_ascii_case("CONCURRENTLY") && words.next().is_some()
        }
        _ => false,
    }
}

fn contains_restricted_keyword(sql: &str, mode: MigrationMode) -> bool {
    let upper = sql.to_ascii_uppercase();
    if upper.contains("FERRUM_META") {
        return true;
    }
    upper
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|word| {
            matches!(
                word,
                "SUPERUSER"
                    | "NOSUPERUSER"
                    | "CREATEROLE"
                    | "NOCREATEROLE"
                    | "CREATEDB"
                    | "NOCREATEDB"
                    | "BYPASSRLS"
                    | "NOBYPASSRLS"
                    | "REPLICATION"
                    | "NOREPLICATION"
                    | "COMMIT"
                    | "ROLLBACK"
                    | "SAVEPOINT"
            ) || (mode == MigrationMode::Transactional && word == "CONCURRENTLY")
        })
}
