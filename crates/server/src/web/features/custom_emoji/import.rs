//! `teams-server import-emoji`: the pack of teams-lite, copied into ours.

use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use super::pack::{BAD_ALIAS, check_art, exists, insert_alias, insert_art, name_problem};

/// What an import did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Imported {
    pub imported: usize,
    /// Already in the pack, left as they are.
    pub skipped: usize,
    /// Each name with the reason.
    pub refused: Vec<(String, &'static str)>,
}

/// Copies the pack of teams-lite at `source` into `db`. `source` is only read; a name already in
/// `db` is never overwritten. Art first, then the aliases, each checked as an add is.
pub fn import(db: &Connection, source: &Path) -> rusqlite::Result<Imported> {
    let from = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    from.busy_timeout(std::time::Duration::from_secs(5))?;
    type Row = (String, String, Option<Vec<u8>>, i64);
    let mut rows: Vec<Row> = from
        .prepare(
            "SELECT name, alias_of, content_type, bytes, width, height, source, added_ms
             FROM custom_emoji",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                row.get(3)?,
                row.get::<_, Option<i64>>(7)?.unwrap_or_default(),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    // Art before aliases: an alias needs its target in the pack.
    rows.sort_by_key(|(_, alias_of, ..)| !alias_of.is_empty());
    let writing = db.unchecked_transaction()?;
    let mut done = Imported::default();
    for (name, alias_of, bytes, added_ms) in rows {
        if exists(&writing, &name)? {
            done.skipped += 1;
            continue;
        }
        let problem = match name_problem(&name) {
            Some(sentence) => Some(sentence),
            None if alias_of.is_empty() => {
                let bytes = bytes.unwrap_or_default();
                match check_art(&bytes) {
                    Ok(art) => {
                        insert_art(&writing, &name, art, &bytes, "import", added_ms)?;
                        None
                    }
                    Err(sentence) => Some(sentence),
                }
            }
            None => (insert_alias(&writing, &name, &alias_of, "import", added_ms)? == 0)
                .then_some(BAD_ALIAS),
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
        MAX_ART_BYTES, SHORTCODE, TOO_HEAVY, pack_art, sniff,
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
}
