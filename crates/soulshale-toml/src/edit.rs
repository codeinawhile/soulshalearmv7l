//! Changes single values of a file and leaves the rest of its text as it is.

use std::fmt::Write as _;
use std::ops::Range;

use toml::{Table, Value};
use toml_edit::{Document, Item, Key, TableLike};

/// `text` with the values at `paths` as `wanted` has them: comments, order and formatting stay,
/// a new key goes below the last one of its table (only then dotted keys of one table that stand
/// apart, `a.x` and `a.y`, come together). Everything `paths` does not name is as in `text`. No
/// path lies within another one.
pub fn set<'a>(
    text: &str,
    paths: impl IntoIterator<Item = &'a [String]>,
    wanted: &Table,
) -> Result<String, String> {
    let mut target = crate::parse(text)?;
    let doc = Document::parse(text).map_err(|_| "no TOML".to_owned())?;
    let mut plan = Plan::default();
    for path in paths {
        let value = lookup(wanted, path).ok_or("a changed key has no value")?;
        plan.change(doc.as_table(), &target, path, value)?;
        put(&mut target, path, value)?;
    }
    let edited = plan.apply(text)?;
    match crate::parse(&edited) {
        Ok(result) if result == target => Ok(edited),
        // The values matter more than the comments.
        _ => toml::to_string_pretty(&target).map_err(|e| e.to_string()),
    }
}

/// What to do with the text, by its unchanged positions.
#[derive(Default)]
struct Plan {
    /// Values that are there get their new text.
    replace: Vec<(Range<usize>, String)>,
    remove: Vec<Vec<String>>,
    insert: Vec<(Vec<String>, String)>,
}

impl Plan {
    fn change(
        &mut self,
        doc: &dyn TableLike,
        old: &Table,
        path: &[String],
        value: &Value,
    ) -> Result<(), String> {
        let before = lookup(old, path);
        if before == Some(value) {
            return Ok(());
        }
        match (find(doc, path)?, value) {
            (None, _) => self.insert.push((path.to_vec(), value.to_string())),
            (Some(Item::Value(v)), _) if v.span().is_some() => {
                self.replace
                    .extend(v.span().map(|s| (s, value.to_string())));
            }
            // Within a table only what differs, so its comments stay.
            (Some(Item::Table(_)), Value::Table(new)) => {
                let below = |key: &String| [path, std::slice::from_ref(key)].concat();
                for (key, value) in new {
                    self.change(doc, old, &below(key), value)?;
                }
                let gone = before.and_then(Value::as_table).into_iter();
                let gone = gone.flat_map(Table::keys).filter(|k| !new.contains_key(*k));
                self.remove.extend(gone.map(below));
            }
            _ => {
                self.remove.push(path.to_vec());
                self.insert.push((path.to_vec(), value.to_string()));
            }
        }
        Ok(())
    }

    fn apply(mut self, text: &str) -> Result<String, String> {
        let mut out = text.to_owned();
        self.replace.sort_by_key(|(span, _)| span.start);
        for (span, value) in self.replace.iter().rev() {
            out.replace_range(span.clone(), value);
        }
        if self.remove.is_empty() && self.insert.is_empty() {
            return Ok(out);
        }
        // `toml_edit` writes line feeds only.
        let crlf = out.contains('\n') && out.matches('\n').count() == out.matches("\r\n").count();
        if crlf {
            out = out.replace("\r\n", "\n");
        }
        let mut doc = crate::document(&out)?;
        for path in &self.remove {
            let (last, parents) = path.split_last().ok_or("empty key")?;
            let mut item = doc.as_item_mut();
            for part in parents {
                item = item.get_mut(part).ok_or("no such table")?;
            }
            item.as_table_like_mut().ok_or("no table")?.remove(last);
        }
        let mut top = String::new();
        let bare = !doc.iter().any(|(_, item)| item.is_value());
        for (path, value) in &self.insert {
            let (last, parents) = path.split_last().ok_or("empty key")?;
            if bare && parents.is_empty() {
                let _ = writeln!(top, "{} = {value}", Key::new(last));
                continue;
            }
            let value: toml_edit::Value = value.parse().map_err(|_| "no TOML value")?;
            let mut item = doc.as_item_mut();
            for part in parents {
                let table = item
                    .as_table_like_mut()
                    .ok_or_else(|| format!("{part} is in no table"))?;
                item = table.entry(part).or_insert_with(|| {
                    let mut new = toml_edit::Table::new();
                    new.set_implicit(true);
                    Item::Table(new)
                });
            }
            let table = item
                .as_table_like_mut()
                .ok_or_else(|| format!("{last} is in no table"))?;
            table.insert(last, Item::Value(value));
            if let Some(inline) = item.as_inline_table_mut() {
                inline.fmt();
            }
        }
        out = doc.to_string();
        if !top.is_empty() {
            out = below_head(&out, &top);
        }
        Ok(if crlf { out.replace('\n', "\r\n") } else { out })
    }
}

/// `text`, which has no value outside its tables yet, with the lines `new` below the comment it
/// begins with (one that touches a table's header belongs to that table).
fn below_head(text: &str, new: &str) -> String {
    let (mut at, mut end) = (0, 0);
    for line in text.split_inclusive('\n') {
        let line_text = line.trim();
        if !line_text.is_empty() && !line_text.starts_with('#') {
            break;
        }
        end += line.len();
        if line_text.is_empty() {
            at = end;
        }
    }
    if end == text.len() {
        at = end;
    }
    let (head, rest) = text.split_at(at);
    let feed = if head.is_empty() || head.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let gap = if rest.is_empty() { "" } else { "\n" };
    format!("{head}{feed}{new}{gap}{rest}")
}

fn find<'a>(doc: &'a dyn TableLike, path: &[String]) -> Result<Option<&'a Item>, String> {
    let (last, parents) = path.split_last().ok_or("empty key")?;
    let mut table = doc;
    for part in parents {
        let Some(item) = table.get(part) else {
            return Ok(None);
        };
        table = item
            .as_table_like()
            .ok_or_else(|| format!("{part} is no table"))?;
    }
    Ok(table.get(last))
}

fn lookup<'a>(table: &'a Table, path: &[String]) -> Option<&'a Value> {
    let (first, rest) = path.split_first()?;
    rest.iter().try_fold(table.get(first)?, |v, k| v.get(k))
}

fn put(table: &mut Table, path: &[String], value: &Value) -> Result<(), String> {
    let (last, parents) = path.split_last().ok_or("empty key")?;
    let mut at = table;
    for part in parents {
        at = at
            .entry(part.clone())
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .ok_or_else(|| format!("{part} is no table"))?;
    }
    at.insert(last.clone(), value.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` after `key` (dotted) got `value`.
    fn after(text: &str, changes: &[(&str, &str)]) -> String {
        let mut wanted = crate::parse(text).expect("TOML");
        let mut paths: Vec<Vec<String>> = Vec::new();
        for (key, value) in changes {
            let path: Vec<String> = key.split('.').map(str::to_owned).collect();
            put(&mut wanted, &path, &crate::value(value).expect("a value")).expect("a table");
            paths.push(path);
        }
        let edited = set(text, paths.iter().map(Vec::as_slice), &wanted).expect("edited");
        assert_eq!(crate::parse(&edited).expect("TOML"), wanted, "{edited}");
        edited
    }

    const FILE: &str = "\
# The shop's settings.

# Careful: opens the shop!
open   = false # the owner's note
b.x = 1
names = [ 'a',
  \"b\", # second
]
b.y = 0x10

# Prices
[prices] # in coins
apple = 1.50

  # Limits per player
  [prices.limits]
  day = { max = 5, warn = 4 }
# the end
";

    #[test]
    fn only_the_changed_values_differ() {
        assert_eq!(after(FILE, &[("open", "false")]), FILE);
        let edited = after(
            FILE,
            &[
                ("open", "true"),
                ("prices.apple", "2.0"),
                ("prices.limits.day.max", "64"),
                ("b.y", "3"),
            ],
        );
        let by_hand = FILE
            .replace("open   = false", "open   = true")
            .replace("1.50", "2.0")
            .replace("max = 5", "max = 64")
            .replace("0x10", "3");
        assert_eq!(edited, by_hand);
        let file = FILE.replace("b.y = 0x10\n", "");
        let crlf = file.replace('\n', "\r\n");
        let edited = after(&crlf, &[("open", "true"), ("prices.pear", "3")]);
        let by_hand = file
            .replace("open   = false", "open   = true")
            .replace("1.50\n", "1.50\npear = 3\n")
            .replace('\n', "\r\n");
        assert_eq!(edited, by_hand);
    }

    #[test]
    fn new_keys_leave_the_rest_alone() {
        let file = FILE.replace("b.y = 0x10\n", "");
        assert_eq!(
            after(
                &file,
                &[
                    ("prices.pear", "3"),
                    ("prices.limits.week", "9"),
                    ("prices.limits.day.min", "1"),
                    ("top", "\"x\""),
                    ("new.sub.key", "[1]"),
                ],
            ),
            file.replace("1.50\n", "1.50\npear = 3\n")
                .replace("warn = 4 }\n", "warn = 4, min = 1 }\nweek = 9\n")
                .replace("]\n\n# Prices", "]\ntop = \"x\"\n\n# Prices")
                .replace("# the end\n", "\n[new.sub]\nkey = [1]\n# the end\n")
        );
        // Tables as values stay on one line.
        assert_eq!(
            after(
                "[x]\na = 1\n",
                &[("x.b", "{ c = 1 }"), ("x.d", "[{ e = 1 }]")]
            ),
            "[x]\na = 1\nb = { c = 1 }\nd = [{ e = 1 }]\n"
        );
        // A file with comments only, and one with tables only.
        let hint = "# Settings\n# open = true\n";
        assert_eq!(after(hint, &[("a", "1")]), format!("{hint}a = 1\n"));
        assert_eq!(after("", &[("a.b", "1")]), "[a]\nb = 1\n");
        let tables = "# Settings\n\n# One\n[one]\na = 1\n";
        assert_eq!(
            after(tables, &[("a", "1"), ("z k", "2")]),
            "# Settings\n\na = 1\n\"z k\" = 2\n\n# One\n[one]\na = 1\n"
        );
    }

    #[test]
    fn a_table_changes_by_its_keys() {
        assert_eq!(
            after(
                "[one]\n# A\na = 1\n# B\nb = 2\n\n[one.two]\nc = 3 # C\n",
                &[("one", "{ a = 5, two = { c = 3 }, d = 4 }")]
            ),
            "[one]\n# A\na = 5\nd = 4\n\n[one.two]\nc = 3 # C\n"
        );
        assert_eq!(
            after("a = 1 # A\n\n[[list]]\nx = 1\n", &[("list", "[]")]),
            "a = 1 # A\nlist = []\n"
        );
    }
}
