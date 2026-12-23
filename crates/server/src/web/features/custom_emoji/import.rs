//! `teams-server import-emoji`: the pack of teams-lite, copied into ours.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use super::pack::{
    BAD_ALIAS, BAD_NAME, check_art, exists, insert_alias, insert_art, name_problem, pack_art,
};

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub imported: usize,
    /// Already in the pack, left as they are.
    pub skipped: usize,
    /// Each name with the reason.
    pub refused: Vec<(String, &'static str)>,
}

/// A name shown for a row whose name cannot be read.
const NO_NAME: &str = "(no name)";

/// One row of teams-lite's table. `None` where a column holds something it never writes.
struct Row {
    name: Option<String>,
    alias_of: Option<String>,
    /// `None` also for bytes stored as anything but a BLOB: no picture.
    bytes: Option<Vec<u8>>,
    added_ms: i64,
}

fn text(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Text(text) => std::str::from_utf8(text).ok().map(str::to_owned),
        _ => None,
    }
}

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    let alias_of = row.get_ref(1)?;
    Ok(Row {
        name: text(row.get_ref(0)?),
        alias_of: match alias_of {
            ValueRef::Null => Some(String::new()),
            other => text(other),
        },
        bytes: match row.get_ref(3)? {
            ValueRef::Blob(bytes) => Some(bytes.to_vec()),
            _ => None,
        },
        added_ms: row.get_ref(7)?.as_i64().unwrap_or_default(),
    })
}

/// Copies the pack of teams-lite at `source` into `db`. `source` is only read; a name already in
/// `db` is never overwritten. Art first, then the aliases, each checked as an add is. A row that
/// cannot be read is refused, the others still come.
pub fn import(db: &Connection, source: &Path) -> rusqlite::Result<Imported> {
    let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    from.busy_timeout(std::time::Duration::from_secs(5))?;
    let mut rows: Vec<Row> = from
        .prepare(
            "SELECT name, alias_of, content_type, bytes, width, height, source, added_ms
             FROM custom_emoji",
        )?
        .query_map([], read_row)?
        .collect::<rusqlite::Result<_>>()?;
    // Art before aliases: an alias needs its target in the pack.
    rows.sort_by_key(|row| row.alias_of.as_deref() != Some(""));
    let writing = db.unchecked_transaction()?;
    let mut done = Imported::default();
    // Names already ours, with the bytes the source has under them.
    let mut skipped: HashMap<String, Option<Vec<u8>>> = HashMap::new();
    // Art this run added: an alias may also point there.
    let mut added: HashSet<String> = HashSet::new();
    for row in rows {
        let Some(name) = row.name else {
            done.refused.push((NO_NAME.to_owned(), BAD_NAME));
            continue;
        };
        let Some(alias_of) = row.alias_of else {
            done.refused.push((name, BAD_ALIAS));
            continue;
        };
        if exists(&writing, &name)? {
            done.skipped += 1;
            skipped.insert(name, row.bytes);
            continue;
        }
        let problem = match name_problem(&name) {
            Some(sentence) => Some(sentence),
            None if alias_of.is_empty() => {
                let bytes = row.bytes.unwrap_or_default();
                match check_art(&bytes) {
                    Ok(art) => {
                        insert_art(&writing, &name, art, &bytes, "import", row.added_ms)?;
                        added.insert(name.clone());
                        None
                    }
                    Err(sentence) => Some(sentence),
                }
            }
            None => {
                // Our art under a skipped name may be another picture, and a name the source lacks
                // surely is: the alias goes only to art of this run or to the same picture.
                let other_art = match skipped.get(&alias_of) {
                    Some(theirs) => {
                        theirs.is_none()
                            || pack_art(&writing, &alias_of)?.map(|ours| ours.bytes) != *theirs
                    }
                    None => !added.contains(&alias_of),
                };
                (other_art
                    || insert_alias(&writing, &name, &alias_of, "import", row.added_ms)? == 0)
                    .then_some(BAD_ALIAS)
            }
        };
        match problem {
            Some(sentence) => done.refused.push((name, sentence)),
            None => done.imported += 1,
        }
    }
    writing.commit()?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;
    use crate::web::features::custom_emoji::TABLE;
    use crate::web::features::custom_emoji::pack::tests::png;
    use crate::web::features::custom_emoji::pack::{
        BAD_TYPE, MAX_ART_BYTES, SHORTCODE, TOO_HEAVY, pack_art, sniff,
    };

    #[test]
    fn an_import_copies_what_is_new_and_never_writes_the_source() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("teams-lite.sqlite");
        {
            let lite = Connection::open(&source).unwrap();
            lite.execute_batch(TABLE).unwrap();
            let row = |name: &str, alias_of: &str, bytes: Option<Vec<u8>>| {
                lite.execute(
                    "INSERT INTO custom_emoji (name, alias_of, content_type, bytes, source, added_ms) VALUES (?1, ?2, 'image/png', ?3, 'upload', 42)",
                    params![name, alias_of, bytes],
                )
                .unwrap();
            };
            row("pp", "party", None);
            row("party", "", Some(png(8, 8, 30)));
            row("mine", "", Some(png(8, 8, 30)));
            row("huge", "", Some(png(8, 8, MAX_ART_BYTES + 1)));
            row("ppp", "pp", None);
            row("tada", "", Some(png(8, 8, 30)));
        }
        let before = std::fs::read(&source).unwrap();
        let ours = crate::web::open_db(folder.path()).unwrap();
        insert_art(
            &ours,
            "mine",
            sniff(&png(4, 4, 24)).unwrap(),
            &png(4, 4, 24),
            "upload",
            1,
        )
        .unwrap();
        let done = import(&ours, &source).unwrap();
        assert_eq!(
            done,
            Imported {
                imported: 2,
                skipped: 1,
                refused: vec![
                    ("huge".to_owned(), TOO_HEAVY),
                    ("tada".to_owned(), SHORTCODE),
                    ("ppp".to_owned(), BAD_ALIAS)
                ],
            }
        );
        assert_eq!(pack_art(&ours, "pp").unwrap().unwrap().name, "party");
        assert_eq!(
            pack_art(&ours, "mine").unwrap().unwrap().bytes,
            png(4, 4, 24),
            "never overwritten"
        );
        let (source_kind, added): (String, i64) = ours
            .query_row(
                "SELECT source, added_ms FROM custom_emoji WHERE name = 'party'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((source_kind.as_str(), added), ("import", 42));
        assert_eq!(
            import(&ours, &source).unwrap().skipped,
            3,
            "a second run adds nothing"
        );
        assert_eq!(std::fs::read(&source).unwrap(), before);
    }

    /// Bad rows are refused one by one; an alias of a name we kept goes only to the same picture, and
    /// never to art the source has not got.
    #[test]
    fn odd_rows_are_refused_and_aliases_keep_their_picture() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("teams-lite.sqlite");
        {
            let lite = Connection::open(&source).unwrap();
            lite.execute_batch(TABLE).unwrap();
            let row = |name: Option<&str>, alias_of: &str, bytes: rusqlite::types::Value| {
                lite.execute(
                    "INSERT INTO custom_emoji (name, alias_of, bytes) VALUES (?1, ?2, ?3)",
                    params![name, alias_of, bytes],
                )
                .unwrap();
            };
            let blob = |bytes: Vec<u8>| rusqlite::types::Value::Blob(bytes);
            row(None, "", blob(png(8, 8, 30)));
            row(
                Some("texty"),
                "",
                rusqlite::types::Value::Text("png".to_owned()),
            );
            row(Some("good"), "", blob(png(8, 8, 30)));
            row(Some("party"), "", blob(png(8, 8, 30)));
            row(Some("pp"), "party", rusqlite::types::Value::Null);
            row(Some("same"), "", blob(png(4, 4, 24)));
            row(Some("twin"), "same", rusqlite::types::Value::Null);
            row(Some("stray"), "mine", rusqlite::types::Value::Null);
        }
        let ours = crate::web::open_db(folder.path()).unwrap();
        for name in ["party", "same", "mine"] {
            let bytes = png(4, 4, 24);
            insert_art(&ours, name, sniff(&bytes).unwrap(), &bytes, "upload", 1).unwrap();
        }
        let done = import(&ours, &source).unwrap();
        assert_eq!(
            done,
            Imported {
                imported: 2,
                skipped: 2,
                refused: vec![
                    (NO_NAME.to_owned(), BAD_NAME),
                    ("texty".to_owned(), BAD_TYPE),
                    ("pp".to_owned(), BAD_ALIAS),
                    ("stray".to_owned(), BAD_ALIAS),
                ],
            }
        );
        assert!(pack_art(&ours, "good").unwrap().is_some());
        assert_eq!(pack_art(&ours, "twin").unwrap().unwrap().name, "same");
    }
}
