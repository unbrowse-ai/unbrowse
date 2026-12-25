//! An answer, field by field, and the part of it a call hands back. A site answers with everything its page needs
//! (ids, flags, images, tracking, every record's every attribute), and an agent reads all of it as tokens. A route
//! knows what it was learned for, so a call hands back the fields its goal asks for, the records' names, and what
//! says back the caller's search; the reply lists every other field by its path, and the agent adds the ones it
//! wants on its next call, or asks for the whole answer.
//!
//! A path names a field the same way in every record: `items[].title` is each item's title, `byId{}.price` the price
//! of every record of an object keyed by id, `total` a field of the answer itself, `[].name` each name of an answer
//! that is a list. Nothing here knows a site: it reads the goal's words, the shapes values come in, and the answer's
//! own structure.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::goal::{self, Shape};

/// A field of an answer: its path, what kind of value it holds, and one of its values, cut short.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Field {
    pub path: String,
    /// `text`, `long text`, `number`, `true/false`, `money`, `link`, `date`, `address`, `list`, `object` or `empty`.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub example: Option<String>,
    /// The whole value, when it reads as an address with a query: an example is cut short, and a query sits at the end.
    #[serde(skip)]
    pub asking: Option<String>,
    /// The example's text, whole: an example is cut short, and what a record says back of a search can sit past the cut
    /// ("ASOS DESIGN satin midi slip dress").
    #[serde(skip)]
    pub whole: Option<String>,
    /// The list the field sits in was only ever seen holding one record: it wraps the answer (`data[0].results[]`),
    /// and the records are in a list inside it.
    #[serde(skip)]
    pub sole: bool,
    /// The most records one list of its kind was seen holding (the list the field sits in): what repeats most is
    /// what the answer lists.
    #[serde(skip)]
    pub most: usize,
    /// Some record held it as a text no longer than `LONG_TEXT`: a field long in one record and short in others is a
    /// name that ran long there, one long in every record is the records' body.
    #[serde(skip)]
    pub short: bool,
    /// Two records of a list of several held different values here: a value the same in every record (the time the
    /// list was issued) is about the list, not about each record.
    #[serde(skip)]
    pub varies: bool,
}

/// Asks for the whole answer, in a call's `fields`.
pub const ALL: &str = "*";

/// An answer this small is handed back whole: trimming it saves less than listing what was left out costs.
pub const WHOLE_UNDER: usize = 3 * 1024;

/// The most fields a call hands back by default.
const MOST_DEFAULTS: usize = 16;

/// How many records of a list are read for its fields: records are alike, and a field the first ones lack is rare.
const RECORDS_READ: usize = 24;

/// The most paths read from one answer.
const MOST_PATHS: usize = 5000;
const MAX_FIELD_DEPTH: usize = 20;

/// The longest a value that looks like money is, to be an amount: "S$828" is one, "Start trading with $20" mentions one.
const SHORT_MONEY: usize = 24;

/// A text this long is a body, not a value to scan: a description, an article, a page's text.
const LONG_TEXT: usize = 160;

/// Words a record's own name is kept under, wherever it is asked for: what tells one record from the next.
const NAMES: [&str; 9] = ["name", "title", "symbol", "ticker", "slug", "label", "id", "url", "link"];

/// Every field of `answer`, by path, in the order the answer gives them.
pub fn paths(answer: &Value) -> Vec<Field> {
    let mut out: Vec<Field> = Vec::new();
    let mut read = Read::default();
    read.measure(answer, 0);
    walk(answer, "", 0, 0, &mut out, MOST_PATHS, &read);
    // A list's records past the first are read only for fields none of the earlier ones held: whether a long text is
    // long in every record is read from the records themselves (`can_name`).
    for f in out.iter_mut().filter(|f| f.kind == "long text" && !f.short) {
        f.short = any_short_at(answer, &steps(&f.path));
    }
    // The walk reads a list's first record for its fields; whether a field's value changes from record to record is read
    // from the records themselves (including single-element sub-lists nested inside a list of several records).
    for f in out.iter_mut().filter(|f| (f.most > 1 || !records_of(&f.path).is_empty()) && f.kind != "empty" && f.kind != "object") {
        let mut first = None;
        f.varies = differs_at(answer, &steps(&f.path), &mut first);
    }
    out
}

/// Whether two values at `steps` (each list's first `RECORDS_READ` records) differ, `first` holding the first one met.
fn differs_at<'v>(v: &'v Value, steps: &[Step], first: &mut Option<&'v Value>) -> bool {
    match steps.split_first() {
        None if v.is_null() => false,
        None => match first {
            Some(f) => *f != v,
            None => {
                *first = Some(v);
                false
            }
        },
        // A field named with its arguments left out (`search()`) is every key of that name, as `Tree::keep` reads it.
        Some((Step::Key(k), rest)) if k.ends_with("()") => v.as_object().is_some_and(|m| m.iter().any(|(held, x)| field_key(held) == *k && differs_at(x, rest, first))),
        Some((Step::Key(k), rest)) => v.get(k).is_some_and(|x| differs_at(x, rest, first)),
        Some((Step::Each, rest)) => match v {
            Value::Array(items) => items.iter().take(RECORDS_READ).any(|x| differs_at(x, rest, first)),
            Value::Object(map) => map.values().take(RECORDS_READ).any(|x| differs_at(x, rest, first)),
            _ => false,
        },
    }
}

/// Whether some value at `steps` (each list's first `RECORDS_READ` records) is a text no longer than `LONG_TEXT`.
fn any_short_at(v: &Value, steps: &[Step]) -> bool {
    match steps.split_first() {
        None => v.as_str().is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= LONG_TEXT),
        Some((Step::Key(k), rest)) if k.ends_with("()") => v.as_object().is_some_and(|m| m.iter().any(|(held, x)| field_key(held) == *k && any_short_at(x, rest))),
        Some((Step::Key(k), rest)) => v.get(k).is_some_and(|x| any_short_at(x, rest)),
        Some((Step::Each, rest)) => match v {
            Value::Array(items) => items.iter().take(RECORDS_READ).any(|x| any_short_at(x, rest)),
            Value::Object(map) => map.values().take(RECORDS_READ).any(|x| any_short_at(x, rest)),
            _ => false,
        },
    }
}

/// What one pass over an answer learns of each of its objects and lists, read back by `walk`: how many fields each needs
/// and whether an object is records keyed by value (`keyed_records`), each found once, not again at every level above
/// it. Keyed by the value's place in memory: the answer is not changed while it is read.
#[derive(Default)]
struct Read {
    needs: std::collections::HashMap<usize, usize>,
    keyed: std::collections::HashMap<usize, bool>,
}

impl Read {
    fn at(v: &Value) -> usize {
        v as *const Value as usize
    }

    /// How many fields reading `v` would give, as `walk` reads it, up to [`MOST_PATHS`]: a list's records are alike,
    /// so a list needs what its biggest record needs. Noted for `v` and every object and list inside it.
    fn measure(&mut self, v: &Value, depth: usize) -> usize {
        if depth > MAX_FIELD_DEPTH {
            return 1;
        }
        let n = match v {
            Value::Object(map) if map.is_empty() => 1,
            Value::Object(map) => {
                let keyed = keyed_records(map);
                self.keyed.insert(Self::at(v), keyed);
                if keyed {
                    map.values().take(RECORDS_READ).map(|r| self.measure(r, depth + 1)).max().unwrap_or(1)
                } else {
                    map.values().fold(0usize, |n, x| (n + self.measure(x, depth + 1)).min(MOST_PATHS))
                }
            }
            Value::Array(items) if items.iter().any(|i| i.is_object() || i.is_array()) => items.iter().take(RECORDS_READ).map(|i| self.measure(i, depth + 1)).max().unwrap_or(1),
            _ => return 1,
        };
        self.needs.insert(Self::at(v), n);
        n
    }

    fn need(&self, v: &Value) -> usize {
        self.needs.get(&Self::at(v)).copied().unwrap_or(1)
    }

    fn keyed(&self, v: &Value) -> bool {
        self.keyed.get(&Self::at(v)).copied().unwrap_or(false)
    }
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        key.to_string()
    } else {
        format!("{prefix}.{key}")
    }
}

/// A key as a path names it. A key that carries its own arguments (`search({"input":{…}})`, as a client's cache keys
/// a field by what it was asked with) names the same field whatever the arguments: it is written `search()`, and
/// read back as every key of that name (`Tree::keep`). Kept whole, the path held one request's ids and matched no
/// later answer, so a route's default fields found nothing in any answer but the first.
fn field_key(key: &str) -> String {
    match key.split_once('(') {
        Some((name, _)) if key.ends_with(')') && !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') => format!("{name}()"),
        _ => key.to_string(),
    }
}

/// An object of records keyed by their ids (`{"a1": {...}, "b2": {...}}`): five or more members, nearly all objects
/// alike in what they hold. Its keys are values, not field names, so a path reads every record through `{}`.
///
/// Alike is read from every field a member holds, its parts' included, not from its top keys: records of one kind
/// hold the same fields. Parts of one thing that share only a type tag (a form's `stays`, `guests`, `dates`, each with
/// its own fields and a `__typename`) are that thing's fields, not records: read as records, a page's search form stood
/// as the answer's main list, ahead of the results. So are the entries of a cache of different answers that share
/// only their wrapping (each a `status`, a `requestId`, timestamps and a `data` that is another thing every time: a
/// page's menus, its footer, its results): read as records, the cache stood as the answer's main list, credited with
/// every field of every answer in it, and a search handed back the page's menu links in place of its results.
fn keyed_records(map: &Map<String, Value>) -> bool {
    let records: Vec<&Map<String, Value>> = map.values().filter_map(Value::as_object).collect();
    if records.len() < 5 || records.len() * 5 < map.len() * 4 {
        return false;
    }
    let held: Vec<std::collections::BTreeSet<String>> = records.iter().take(RECORDS_READ).map(|r| held_paths(r)).collect();
    // Alike when more than half of what the two hold between them is held by both, or when one holds nothing the other
    // doesn't (a record with its optional fields left out).
    let first = &held[0];
    let alike = |h: &std::collections::BTreeSet<String>| {
        let both = h.intersection(first).count();
        both * 2 > h.union(first).count() || both == h.len().min(first.len())
    };
    held.iter().filter(|h| alike(h)).count() * 5 >= held.len() * 4
}

/// The most fields of one member read to tell whether members are alike: enough to see a record's shape.
const SHAPE_READ: usize = 200;

/// Every field a member holds, by its path inside the member, its parts' included (a list's members read as one).
fn held_paths(record: &Map<String, Value>) -> std::collections::BTreeSet<String> {
    fn go(v: &Value, prefix: &str, depth: usize, out: &mut std::collections::BTreeSet<String>) {
        if out.len() >= SHAPE_READ {
            return;
        }
        match v {
            Value::Object(map) if !map.is_empty() && depth < 8 => {
                for (k, x) in map {
                    go(x, &join(prefix, &field_key(k)), depth + 1, out);
                }
            }
            Value::Array(items) if depth < 8 && items.iter().any(|i| i.is_object() || i.is_array()) => {
                for i in items.iter().take(3) {
                    go(i, &format!("{prefix}[]"), depth + 1, out);
                }
            }
            _ => {
                out.insert(prefix.to_string());
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    for (k, x) in record {
        go(x, &field_key(k), 1, &mut out);
    }
    out
}

/// `held` is how many records the list `prefix` sits in holds here (0 outside any list). `limit` is how many fields the
/// whole read may have reached when this value is done: an object's keys share what is left of it by what each needs
/// (`shares`), so a page's big settings early in its state can't use up the read before its results are reached (a
/// shop's ad and filter tables took all 5000 fields, and its listings were never read). A list's records each take all
/// of what is left: they are alike, and after the first add little.
fn walk(v: &Value, prefix: &str, depth: usize, held: usize, out: &mut Vec<Field>, limit: usize, read: &Read) {
    if out.len() >= limit {
        return;
    }
    if depth > MAX_FIELD_DEPTH {
        note(out, prefix, v, held);
        return;
    }
    match v {
        Value::Object(map) if read.keyed(v) => {
            let each = format!("{prefix}{{}}");
            for r in map.values().take(RECORDS_READ) {
                walk(r, &each, depth + 1, map.len(), out, limit, read);
            }
        }
        Value::Object(map) if map.is_empty() => note(out, prefix, v, held),
        Value::Object(map) => {
            let parts = shares(&map.values().map(|x| read.need(x)).collect::<Vec<_>>(), limit.saturating_sub(out.len()));
            // What a part was given and didn't use goes on to the parts after it.
            let mut carried = 0;
            for ((k, x), part) in map.iter().zip(parts) {
                let start = out.len();
                walk(x, &join(prefix, &field_key(k)), depth + 1, held, out, (start + part + carried).min(limit), read);
                carried = (part + carried).saturating_sub(out.len() - start);
            }
        }
        Value::Array(items) if items.iter().any(|i| i.is_object() || i.is_array()) => {
            let each = format!("{prefix}[]");
            // What the list holds of records: a `null` beside one object is still one record.
            let records = items.iter().filter(|i| i.is_object() || i.is_array()).count();
            for i in items.iter().take(RECORDS_READ) {
                walk(i, &each, depth + 1, records, out, limit, read);
            }
        }
        _ => note(out, prefix, v, held),
    }
}

/// How `room` fields are shared among parts that need `needs`: max-min fair, each part given what it needs if that is
/// no more than an even share of what is left, the biggest parts splitting the rest. With room for all, each part gets
/// what it needs, and the answer is read as it was.
fn shares(needs: &[usize], room: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..needs.len()).collect();
    order.sort_by_key(|&i| needs[i]);
    let mut out = vec![0; needs.len()];
    let mut left = room;
    for (n, &i) in order.iter().enumerate() {
        let even = left / (needs.len() - n);
        out[i] = needs[i].min(even.max(1));
        left = left.saturating_sub(out[i]);
    }
    out
}

/// One value at `path`: a new field, or a better sighting of one already seen (a value where the first record had
/// none).
fn note(out: &mut Vec<Field>, path: &str, v: &Value, held: usize) {
    let sole = held == 1;
    let path = if path.is_empty() { "." } else { path };
    let (kind, example) = kind_of(v);
    let asking = v.as_str().filter(|s| s.contains('?') && !s.contains(char::is_whitespace)).map(String::from);
    let whole = v.as_str().filter(|s| s.chars().count() <= LONG_TEXT && addresses(s).is_empty()).map(|s| s.to_lowercase());
    let short = v.as_str().is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= LONG_TEXT);
    match out.iter_mut().find(|f| f.path == path) {
        Some(f) if f.kind == "empty" && kind != "empty" => {
            f.kind = kind;
            f.example = example;
            f.asking = asking;
            f.whole = whole;
            f.sole &= sole;
            f.most = f.most.max(held);
            f.short |= short;
        }
        // Seen again in a list of several, the list is one of records.
        Some(f) => {
            f.sole &= sole;
            f.most = f.most.max(held);
            f.short |= short;
        }
        None => out.push(Field { path: path.to_string(), kind, example, asking, whole, sole, most: held, short, varies: false }),
    }
}

/// The public network addresses `s` holds, whole, each as where it starts and ends: a dotted quad of four numbers up to
/// 255, or a global IPv6 address. Private and local ones say nothing of who is asking.
fn addresses(s: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    let part = |c: char| c.is_ascii_hexdigit() || c == '.' || c == ':';
    for (at, c) in s.char_indices().chain([(s.len(), ' ')]) {
        if part(c) {
            continue;
        }
        // The address may end in the separator that follows it (`203.0.113.9:sra`): read to its last digit.
        let token = s[from..at].trim_matches([':', '.']);
        let start = from + s[from..at].find(token).unwrap_or(0);
        let head = token.split(':').next().unwrap_or_default();
        let v4 = head.parse::<std::net::Ipv4Addr>().ok().filter(|ip| !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() && !ip.is_broadcast());
        if v4.is_some() {
            out.push((start, start + head.len()));
        } else if token.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| ip.segments()[0] & 0xe000 == 0x2000) {
            out.push((start, start + token.len()));
        }
        from = at + c.len_utf8();
    }
    out
}

/// What a text says with its addresses taken out.
fn unaddressed(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut from = 0;
    for (start, end) in addresses(s) {
        out.push_str(&s[from..start]);
        out.push_str(ADDRESS_HIDDEN);
        from = end;
    }
    out.push_str(&s[from..]);
    out
}

/// What stands for a network address in an answer no one asked it of.
pub const ADDRESS_HIDDEN: &str = "[address]";

/// `answer` with every public network address in it hidden, unless the goal names the field that holds it or the caller
/// asked for that field: a site that says the caller's own address back (in a client id, a log of the request) would
/// put the machine's address in front of an agent, and from there in anything the agent writes. Nothing here knows
/// whose address it is, so a caller who wants one names its field.
pub fn without_addresses(answer: Value, goal_text: &str, asked_for: &[String]) -> Value {
    if asked_for.iter().any(|a| a == ALL) {
        return answer;
    }
    fn walk(v: Value, path: String, goal_text: &str, asked_for: &[String]) -> Value {
        match v {
            Value::String(s) => {
                let asked = asked_for.iter().any(|a| path == *a || path.starts_with(&format!("{a}.")) || path.starts_with(&format!("{a}[]")) || path.starts_with(&format!("{a}{{}}")));
                Value::String(if asked || goal_says(goal_text, &path) { s } else { unaddressed(&s) })
            }
            Value::Array(a) => Value::Array(a.into_iter().map(|x| walk(x, format!("{path}[]"), goal_text, asked_for)).collect()),
            Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| { let p = join(&path, &k); (k, walk(x, p, goal_text, asked_for)) }).collect()),
            other => other,
        }
    }
    walk(answer, String::new(), goal_text, asked_for)
}

/// Whether a goal says a field's own name, in any of its words: `get my ip address` says `ip`.
fn goal_says(goal_text: &str, path: &str) -> bool {
    let said: Vec<String> = goal_text.to_lowercase().split(|c: char| !c.is_alphanumeric()).map(String::from).collect();
    name_words(leaf(path)).iter().any(|w| said.contains(w))
}

fn kind_of(v: &Value) -> (&'static str, Option<String>) {
    match v {
        Value::Null => ("empty", None),
        Value::Bool(b) => ("true/false", Some(b.to_string())),
        Value::Number(n) => ("number", Some(n.to_string())),
        Value::String(s) if s.trim().is_empty() => ("empty", None),
        // Named, so it can be asked for, and never shown as an example.
        Value::String(s) if !addresses(s).is_empty() => ("address", None),
        Value::String(s) => {
            // An address is a link however long it runs: a search's result links carry a token of hundreds of
            // characters, and read as long text they were never the links a goal asked for.
            let kind = if goal::link(s) && (s.starts_with("http") || s.starts_with("//")) {
                "link"
            } else if s.chars().count() > LONG_TEXT {
                "long text"
            } else if goal::money(s) && s.chars().count() <= SHORT_MONEY {
                "money"
            } else if goal::link(s) {
                "link"
            } else if goal::date(s) {
                "date"
            } else {
                "text"
            };
            (kind, Some(cut(s, 24)))
        }
        Value::Array(a) if a.is_empty() => ("empty", None),
        Value::Array(a) => ("list", Some(cut(&Value::Array(a.iter().take(3).cloned().collect()).to_string(), 24))),
        Value::Object(_) => ("object", None),
    }
}

fn cut(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n {
        s
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

fn name_words(key: &str) -> Vec<String> {
    goal::key_words(key)
}

/// What a key names a record by: its last word (`name`, `title`, `slug`), or the word before a last `text`, which says
/// how the name is written rather than what it is (`titleText`, `nameText`).
fn names_as(key: &str) -> Option<String> {
    let w = name_words(key);
    match w.as_slice() {
        [.., named, last] if last == "text" => Some(named.clone()),
        [.., last] => Some(last.clone()),
        [] => None,
    }
}

/// How surely a field is its record's name, the surest first: the shallowest, then the one whose key is the name word
/// alone (`name` before `sellerName`, which names another thing the record holds). A name that runs long in some records
/// is still a name (`can_name`): a shop's product names run past `LONG_TEXT`, and read as body text they were passed
/// over for the seller's name.
fn name_rank(f: &Field) -> (usize, usize) {
    (depth_in(&f.path), name_words(leaf(&f.path)).len())
}

/// Of the fields that can name a record (`NAMES`, best first), the two that tell records apart: a name the same in every
/// record of several names none of them. A price's `currency.symbol` ("$" on every product) was kept as a name, and
/// stood in for the price it was cut from.
fn top_names<'f>(named: impl Iterator<Item = &'f Field>) -> Vec<&'f Field> {
    named.filter(|f| f.most <= 1 || f.varies).take(2).collect()
}

/// Whether a field can stand as its records' name: short text, or long text some record held short (a name that ran
/// long in one record). A field long in every record of several is what the records say, not what they are called: a
/// default of it fills the reply with a few whole records' bodies instead of every record's name.
fn can_name(f: &Field) -> bool {
    f.kind != "long text" || f.short || f.most <= 1
}

/// A field's own name: the last key of its path (`items[].price.amount` is `amount`, under `price`).
fn leaf(path: &str) -> &str {
    let last = path.rsplit('.').next().unwrap_or(path);
    last.trim_end_matches("[]").trim_end_matches("{}")
}

/// The keys a path passes through, without the records' marks: `items[].price.amount` is items, price, amount.
fn keys(path: &str) -> Vec<&str> {
    path.split('.').map(|k| k.trim_end_matches("[]").trim_end_matches("{}")).filter(|k| !k.is_empty()).collect()
}

/// The list of records a path sits in: everything up to its last `[]` or `{}` (`items[].price.amount` is in
/// `items[]`), or the answer itself.
/// The rule `defaults` chooses by, as a number a route's saved defaults are stamped with: raise it whenever `defaults`
/// would choose otherwise for the same answer, and every route's defaults are chosen again once. 2: a list of records
/// beats counts as rich as it, and a name written as text names the record (2026-11-06). 3: a record's name is the one at
/// its top, never a part's deeper in (2026-11-07). 4: a list that leads back to the page is its menu, not its records
/// (2026-11-07). 5: a record says back the search in the whole text it holds, past the example's cut (2026-11-07).
/// 6: parts of one thing that share only a type tag are its fields, not records, a list of one wraps the answer, and
/// a record that carries a price says it (2026-11-11). 7: members of an object keyed by values are records only when
/// alike in every field they hold, not their top keys alone: a cache of different answers in one wrapping is not a list;
/// and an answer's parts share the fields read, so a big early part can't keep its records from being read (2026-11-18).
/// 8: a goal for one thing hands back the thing's own record, not the richest list beside it (2026-11-25).
/// 9: release reads keep fields whose names and values carry a release version (2026-11-26).
/// 10: deep record fields include requested text and handles.
/// 11: a link of any length is a link, `-ies` words are their `-y` keys, highs and lows are a key's max and min, a word
/// for a cost is measured by amounts, a name deep in a record is a part's, and a value the same in every record is the
/// list's (2026-12-04, UNB-373).
/// 12: `stars` matches `stargazer` keys, site navigation/menu/footer/breadcrumb lists are skipped when content lists
/// exist and the goal does not ask for them, `headlines` matches `title` keys, variation and short-name checks traverse
/// parameterised cache keys (`search()`), and a constant/all-zero money field never beats a varying or non-zero field
/// for the asked thing (2026-12-05, UNB-377, UNB-378, UNB-382).
/// 13: single-item goals ignore i18n/translation resource subtrees and deprioritise the page's own site/host name and
/// interleave wanted words round-robin (reserving room for the record's own name), and a search's `saying` list never
/// hijacks `main_list` when it holds none of the goal's asked fields while a multi-record list does (2026-12-05, UNB-392).
pub const DEFAULTS_RULE: u32 = 13;

/// Whether fields chosen as a route's defaults miss every list of records in an answer that has one: chosen before the
/// rule could tell its records from its counts, they hand back the counts alone. Such defaults are chosen again; the
/// choice is the same when the answer is one thing that happens to hold a list.
pub fn misses_the_records(chosen: &[String], all: &[Field]) -> bool {
    let has_records = all.iter().any(|f| !records_of(&f.path).is_empty() && f.kind != "empty" && f.kind != "object");
    has_records && !chosen.is_empty() && chosen.iter().all(|p| records_of(p).is_empty())
}

/// Whether field `path` equals `chosen` or sits inside it (`.`, `[]`, or `{}` boundary).
fn path_chosen(path: &str, chosen: &str) -> bool {
    path.strip_prefix(chosen).is_some_and(|rest| rest.is_empty() || rest.starts_with('.') || rest.starts_with("[]") || rest.starts_with("{}"))
}

/// Whether fields chosen as a route's defaults hold none of the fields its goal names while the answer holds some: a
/// reply of them answers nothing that was asked (a search's page title alone, for a goal of titles and links). Such
/// defaults are chosen again.
pub fn misses_the_goal(chosen: &[String], all: &[Field], goal_text: &str) -> bool {
    let wanted = goal::fields(goal_text);
    let chose = |p: &str| chosen.iter().any(|k| path_chosen(p, k));
    let held = |pick: &dyn Fn(&Field) -> bool| wanted.iter().any(|w| all.iter().any(|f| pick(f) && holds(f, w)));
    !chosen.is_empty() && !chosen.iter().any(|c| c == ALL) && held(&|_| true) && !held(&|f| chose(&f.path))
}

/// Whether the records fields chosen as a route's defaults lead with (the list of their first field) are missing from an
/// answer: present in none of its fields, there with nothing in them, or holding elements of a different variant so none
/// of the chosen fields under that list match a populated leaf (which would project as `[null, ...]`). A search that
/// answers one word with one kind of card and another word with a different card shape or list then re-chooses defaults
/// instead of keeping only ambient page fields and nulls.
pub fn records_gone(chosen: &[String], all: &[Field]) -> bool {
    let Some(list) = chosen.first().map(|p| records_of(p)).filter(|l| !l.is_empty()) else { return false };
    !all.iter().any(|f| {
        f.kind != "empty"
            && f.kind != "object"
            && path_chosen(&f.path, list)
            && chosen.iter().any(|k| path_chosen(k, list) && path_chosen(&f.path, k))
    })
}

/// The list of records with the most fields, when one has enough to be records rather than a list of settings. A list
/// only ever seen holding one record wraps the answer and is passed over for one that holds several: a page's state
/// handed over as `clientData[0][1]` has every field of the page in that one "record", and its results in a list inside.
fn richest_list<'f>(fields: &[&'f Field]) -> Option<&'f str> {
    richest_list_of(fields, None)
}

/// Every list a path sits in, outermost first: `a[].b.c[].d` is in `a[]` and `a[].b.c[]`.
fn lists_on_the_way(path: &str) -> Vec<&str> {
    path.match_indices("[]").chain(path.match_indices("{}")).map(|(at, _)| &path[..at + 2]).collect()
}

/// [`richest_list`], choosing only among `among` where it is given: the lists' sizes still count every field under
/// them.
fn richest_list_of<'f>(fields: &[&'f Field], among: Option<&std::collections::HashSet<&str>>) -> Option<&'f str> {
    let allowed = |l: &str| among.is_none_or(|a| a.contains(l));
    let mut by_list: std::collections::BTreeMap<&str, (usize, bool)> = std::collections::BTreeMap::new();
    for f in fields {
        let seen = by_list.entry(records_of(&f.path)).or_insert((0, true));
        seen.0 += 1;
        seen.1 &= f.sole;
    }
    // What an answer lists is what repeats most and says most: a list is weighed by how many records one of it holds,
    // times all its records hold, parts included (a flight's legs and fares are the flight's). A flight with two legs
    // is then no rival to the two hundred flights, and a page's three zones none to the twenty products in one of
    // them. Counted by its own fields alone, a record whose fields mostly sit in its parts lost to one of those parts,
    // and a call handed back legs with no flight and no fare.
    let most = |l: &str| fields.iter().filter(|f| records_of(&f.path) == l).map(|f| f.most).max().unwrap_or(0);
    let several: Vec<&str> = by_list.iter().filter(|(l, (_, sole))| !l.is_empty() && !*sole).map(|(l, _)| *l).collect();
    let held = |l: &str| by_list.iter().filter(|(m, _)| m.starts_with(l)).map(|(_, (n, _))| *n).sum::<usize>();
    if let Some(best) = several.iter().copied().filter(|l| allowed(l) && held(l) >= 3).max_by_key(|l| (most(l) * held(l), std::cmp::Reverse(l.len()))) {
        return Some(best);
    }
    // When filtering to lists that echoed an input (`among`), do not settle for a single-element outer envelope
    // (such as a `[[key, {filters, results}]]` tuple whose filter chip echoed the query) while real multi-record
    // lists exist inside it: let the caller fall back to the richest multi-record list.
    if among.is_some() && several.iter().any(|l| held(l) >= 3) {
        return None;
    }
    by_list.into_iter().filter(|(l, (n, _))| !l.is_empty() && allowed(l) && *n >= 3).max_by_key(|(l, (n, sole))| (!*sole, *n, std::cmp::Reverse(l.len()))).map(|(l, _)| l)
}


/// Whether a field is a price: text that shows an amount of money, or a number whose own key names one
/// (`totalPrice`, `fare`, `amount`), as an API hands a price over without its currency sign.
fn priced(f: &Field) -> bool {
    let figure = f.kind == "number" || f.example.as_deref().is_some_and(|e| e.replace(',', "").parse::<f64>().is_ok());
    // By its own key: a discount or a tax kept under `price` is a part of the price, not the price.
    f.kind == "money" || (figure && name_words(leaf(&f.path)).iter().any(|w| crate::goal::names_a_cost(w)))
}

/// How far down a record a field sits, from the path after the record (`.dates.startDate` is 2): its keys, and each list
/// on the way as a step more (`.presaleDates[].startDateTime` is 3), a part kept in a list being further from the record.
fn steps_down(rest: &str) -> usize {
    keys(rest).len() + rest.matches("[]").count() + rest.matches("{}").count()
}

/// How deep a field sits in its record: the keys between the record and it (`items[].title` is 1, `items[].price.label.title` 3).
/// A record's own name sits at its top; a title deeper in is a part's (a price box's heading, the same on every record).
fn depth_in(path: &str) -> usize {
    keys(&path[records_of(path).len()..]).len()
}

fn records_of(path: &str) -> &str {
    match path.rfind("[]").into_iter().chain(path.rfind("{}")).max() {
        Some(at) => &path[..at + 2],
        None => "",
    }
}

/// Whether the list a field sits in names `word`: `output.listingCards.links[].text` sits in a list of a page's
/// listings, so a search for listings answered with its links holds listings. Etsy.com, 10 December 2026: the route
/// returned exactly those links and the reply was refused for "holding none of the fields the goal asks for",
/// naming the walked answer's per-visit A/B keys instead.
fn names_the_list(path: &str, word: &str) -> bool {
    let list = records_of(path);
    let container = list.trim_end_matches("[]").trim_end_matches("{}");
    !container.is_empty() && keys(container).iter().any(|k| name_words(k).iter().any(|w| same_word(w, word)))
}

/// Whether `word` (a goal's) names the field: a key inside its record (`items[].price.amount` is price, amount), by the
/// key's own words, plural or not. The list's own name (`markets` in `markets[].ticker`) names every record, not one
/// of their fields.
fn names(path: &str, word: &str) -> bool {
    let inside = &path[records_of(path).len()..];
    keys(inside).iter().any(|k| name_words(k).iter().any(|w| same_word(w, word)))
}

/// Whether `word` matches a key inside the record directly (not through a `SAME_WORDS` alias), so an exact field like
/// `editorial.headline` beats a shallower alias like `title` when both exist.
fn exact_names(path: &str, word: &str) -> bool {
    let inside = &path[records_of(path).len()..];
    keys(inside).iter().any(|k| name_words(k).iter().any(|w| exact_word(w, word)))
}

fn requested_text(f: &Field, word: &str) -> Option<bool> {
    let key = name_words(leaf(&f.path));
    let shows_text = matches!(f.kind, "text" | "long text");
    match word {
        "text" => Some(shows_text && (key.last().is_some_and(|w| w == "text") || key == ["text", "content"])),
        "handle" => Some(shows_text && (key.last().is_some_and(|w| w == "handle" || w == "username") || key == ["screen", "name"] || key == ["user", "name"])),
        _ => None,
    }
}

/// Whether a field's own key is a price of the moment by its words (`tick.close`, `bestBid`, `last`).
fn traded(path: &str) -> bool {
    name_words(leaf(path)).iter().any(|w| goal::TRADED.contains(&w.as_str()))
}

fn singular(w: &str) -> std::borrow::Cow<'_, str> {
    // `salaries` is asked for under a key `salary`, `companies` under `company`.
    if let Some(stem) = w.strip_suffix("ies").filter(|s| s.chars().count() >= 3) {
        return std::borrow::Cow::Owned(format!("{stem}y"));
    }
    match w.strip_suffix('s') {
        Some(s) if s.chars().count() >= 3 && !s.ends_with('s') => std::borrow::Cow::Borrowed(s),
        _ => std::borrow::Cow::Borrowed(w),
    }
}

/// Words that name the same thing across goals and JSON keys: a goal's `highs`/`lows` are `max`/`min`, `stars`
/// matches `stargazer` (`stargazerCount`), and `headlines` matches `title`.
const SAME_WORDS: [&[&str]; 4] = [
    &["high", "max", "maximum", "highest"],
    &["low", "min", "minimum", "lowest"],
    &["star", "stargazer"],
    &["title", "headline"],
];

/// Whether a key's word `key` matches `word` directly (plural or not), without a `SAME_WORDS` alias.
fn exact_word(key: &str, word: &str) -> bool {
    singular(key) == singular(word)
}

/// Whether a key's word `key` names what a goal's word `word` asks for: the same word, plural or not, or one that names
/// the same end of a range (`SAME_WORDS`).
fn same_word(key: &str, word: &str) -> bool {
    let (k, w) = (singular(key), singular(word));
    k == w || SAME_WORDS.iter().any(|g| g.contains(&k.as_ref()) && g.contains(&w.as_ref()))
}

/// Whether `value` is an address that asks `page` again: the same host and path, with a query that still holds a value of
/// the page's own query. A product's link may carry the search too, on another path, and a record's link on the page's
/// own path (`/item?id=5`) that carries none of it is a record.
fn asks_the_page_again(value: &str, page: &url::Url) -> bool {
    if !value.contains('?') {
        return false;
    }
    let Ok(to) = page.join(value) else { return false };
    let same = to.host_str() == page.host_str() && to.path().trim_end_matches('/') == page.path().trim_end_matches('/');
    let held: Vec<String> = page.query_pairs().map(|(_, v)| v.to_lowercase()).filter(|v| v.chars().count() >= 2).collect();
    same && to.query_pairs().any(|(_, v)| held.iter().any(|h| v.to_lowercase().contains(h.as_str())))
}

/// The lists of an answer whose records lead back to `page` still asking what it was asked: other ways of asking it (its
/// filters, its tabs, the searches it suggests, its next page). They are the page's menu, not what it found, however much
/// each record says of itself: a filter describes its look and its link at length, and a found record may be an id and
/// an image. A list inside one is part of it.
fn menus_of(fields: &[Field], page: &url::Url) -> Vec<String> {
    let mut out: Vec<String> = fields
        .iter()
        .filter(|f| !records_of(&f.path).is_empty() && f.asking.as_deref().is_some_and(|e| asks_the_page_again(e, page)))
        .map(|f| records_of(&f.path).to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Strict site-chrome list names (navigation bars, submenus, footers, breadcrumbs) that sit beside a page's real
/// content lists in embedded framework state (`__NEXT_DATA__`, etc.).
const NAV_CHROME_WORDS: [&str; 6] = ["navigation", "nav", "navbar", "submenu", "footer", "breadcrumb"];
const CHROME_LIST_WORDS: [&str; 7] = ["navigation", "nav", "navbar", "menu", "submenu", "footer", "breadcrumb"];

/// Lists of site chrome (navigation trees, menus, footers, breadcrumbs) in `fields`, skipped unless `goal_text` asks
/// for them or no other list of records exists in the answer. A list whose only chrome word is `menu` is kept when it
/// carries priced items (such as a restaurant or service menu) or uniquely holds a field the goal asks for.
fn chrome_menus_of(fields: &[Field], goal_text: &str, wanted: &[goal::Field]) -> Vec<String> {
    let goal_wants_chrome = goal_text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .flat_map(name_words)
        .any(|w| CHROME_LIST_WORDS.contains(&singular(&w).as_ref()));
    if goal_wants_chrome {
        return Vec::new();
    }
    let has_word = |list: &str, words: &[&str]| {
        !list.is_empty()
            && keys(list)
                .iter()
                .any(|k| name_words(k).iter().any(|w| words.contains(&singular(w).as_ref())))
    };
    let is_strict_nav = |list: &str| has_word(list, &NAV_CHROME_WORDS);
    let is_menu_only = |list: &str| !is_strict_nav(list) && has_word(list, &["menu"]);
    let is_non_chrome = |list: &str| !list.is_empty() && !has_word(list, &CHROME_LIST_WORDS);
    let has_content_list = fields.iter().any(|f| {
        let list = records_of(&f.path);
        is_non_chrome(list) && f.kind != "empty" && f.kind != "object"
    });
    if !has_content_list {
        return Vec::new();
    }
    let menu_looks_like_content = |list: &str| {
        let in_list = |f: &&Field| f.path.starts_with(list) && f.kind != "empty" && f.kind != "object";
        if fields.iter().filter(in_list).any(priced) {
            return true;
        }
        wanted.iter().any(|w| {
            let matches_w = |f: &Field| names(&f.path, &w.word) || looks_like(f, w.shape);
            fields.iter().filter(in_list).any(&matches_w)
                && !fields.iter().any(|f| is_non_chrome(records_of(&f.path)) && f.kind != "empty" && f.kind != "object" && matches_w(f))
        })
    };
    let mut out: Vec<String> = fields
        .iter()
        .map(|f| records_of(&f.path))
        .filter(|list| is_strict_nav(list) || (is_menu_only(list) && !menu_looks_like_content(list)))
        .map(String::from)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A part of an answer's records that says one of the record's own fields again with markup added (`copies`).
#[derive(Clone, Debug, PartialEq)]
pub struct MarkedCopy {
    /// The part's path: the copy itself (`items[].titleMarked`), the part named for the field it copies and holding
    /// what it says of the match beside it (`hits[]._marked.title`), or the part that holds one such part for each of
    /// the record's fields (`hits[]._marked`).
    pub part: String,
    /// The field it copies (`hits[].title`).
    pub of: String,
    /// The part holds a copy for each of several of the record's fields, each under that field's name.
    pub echo: bool,
}

/// `s` with its markup's tags taken out (`go <em>rust</em>` is `go rust`). A `<` that opens no tag stays.
fn unmarked(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let name = tail.strip_prefix('/').unwrap_or(tail);
        match tail.find('>') {
            Some(end) if name.starts_with(|c: char| c.is_ascii_alphabetic()) && !tail[..end].contains('<') => rest = &tail[end + 1..],
            _ => {
                out.push('<');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The part a path sits in: `hits[]._marked.title` is in `hits[]._marked`, `hits[].title` in `hits[]`. None at the top.
fn parent(path: &str) -> Option<&str> {
    path.rsplit_once('.').map(|(p, _)| p)
}

/// Whether `path` is `part` or sits inside it.
fn under(path: &str, part: &str) -> bool {
    path.strip_prefix(part).is_some_and(|r| r.is_empty() || r.starts_with('.') || r.starts_with("[]") || r.starts_with("{}"))
}

/// The members of the part at `at`, each with the keys it holds: `hits[]._marked` holds `title` (value, words) and
/// `url` (value, words).
fn members<'f>(fields: &'f [Field], at: &str) -> Vec<(&'f str, std::collections::BTreeSet<&'f str>)> {
    let mut out: Vec<(&str, std::collections::BTreeSet<&str>)> = Vec::new();
    for f in fields {
        let Some(rest) = f.path.strip_prefix(at).and_then(|r| r.strip_prefix('.')) else { continue };
        let mut keys = rest.split('.').map(|k| k.trim_end_matches("[]").trim_end_matches("{}"));
        let Some(k) = keys.next() else { continue };
        let i = match out.iter().position(|(m, _)| *m == k) {
            Some(i) => i,
            None => {
                out.push((k, std::collections::BTreeSet::new()));
                out.len() - 1
            }
        };
        out[i].1.extend(keys.next());
    }
    out
}

/// The parts of an answer's records that say one of the record's fields again with markup added, as a search echoes
/// each field with the words it matched marked: a field whose text, its tags taken out, is the text of another field
/// of the same record. The copy is the part named for the field it copies when it sits in one (`_marked.title`, with
/// the match's level and words beside it), and the part around those when every member of it is laid out the same way
/// and most are named for the record's own fields (`_marked`, holding `title`, `url`, `author`). A field equal to
/// another with no markup added (an id said twice) is no copy: nothing tells which of the two is the record's. Nothing
/// here knows a site: it reads the record's own values.
pub fn copies(fields: &[Field]) -> Vec<MarkedCopy> {
    let mut out: Vec<MarkedCopy> = Vec::new();
    for f in fields {
        let Some(marked) = f.whole.as_deref() else { continue };
        let plain = unmarked(marked);
        if plain == marked || plain.trim().is_empty() || out.iter().any(|c| under(&f.path, &c.part)) {
            continue;
        }
        let record = records_of(&f.path);
        let inside = |p: &str| p.len() > record.len();
        // The field it copies: the record's, outside the part the copy sits in.
        let around = parent(&f.path).filter(|&p| inside(p));
        let Some(of) = fields
            .iter()
            .find(|g| g.path != f.path && records_of(&g.path) == record && g.whole.as_deref() == Some(plain.as_str()) && !around.is_some_and(|p| under(&g.path, p)))
        else {
            continue;
        };
        let mut copy = MarkedCopy { part: f.path.clone(), of: of.path.clone(), echo: false };
        if let Some(named) = around.filter(|&p| leaf(p) == leaf(&of.path)) {
            copy.part = named.to_string();
            if let Some(holder) = parent(named).filter(|&p| inside(p) && !under(&of.path, p)) {
                let held = members(fields, holder);
                let laid_out = held.iter().find(|(k, _)| *k == leaf(named)).map(|(_, keys)| keys.clone()).unwrap_or_default();
                let alike = held.iter().all(|(_, keys)| !keys.is_empty() && keys.is_subset(&laid_out));
                let named_for = held.iter().filter(|(k, _)| fields.iter().any(|x| x.path == join(record, k))).count();
                if held.len() >= 2 && alike && named_for * 2 > held.len() {
                    copy.part = holder.to_string();
                    copy.echo = true;
                }
            }
        }
        out.retain(|c| !under(&c.part, &copy.part));
        out.push(copy);
    }
    out
}

/// Whether the goal asks for a copy by a word of the part's own name that the field it copies lacks (`marked`, in
/// `search stories with their marked titles`): a copy the goal names is one of its fields.
fn asked_for_copy(c: &MarkedCopy, wanted: &[goal::Field]) -> bool {
    let own = name_words(leaf(&c.of));
    let words: Vec<String> = name_words(leaf(&c.part)).into_iter().filter(|w| !own.contains(w)).collect();
    wanted.iter().any(|w| words.iter().any(|k| singular(k) == singular(&w.word)))
}

/// The field a path under the copy `c` stands in for: the record's field of the same name, for a part that copies
/// several (`hits[]._marked.url.value` is `hits[].url`), else the one it copies.
fn original(c: &MarkedCopy, path: &str, fields: &[Field]) -> Option<String> {
    if !c.echo {
        return Some(c.of.clone());
    }
    let k = path.get(c.part.len() + 1..)?.split('.').next()?.trim_end_matches("[]").trim_end_matches("{}");
    let p = join(records_of(&c.of), k);
    fields.iter().any(|f| f.path == p && f.kind != "empty").then_some(p)
}

fn looks_like(field: &Field, shape: Shape) -> bool {
    match shape {
        Shape::Money => field.kind == "money",
        Shape::Link => field.kind == "link",
        Shape::Date => field.kind == "date",
        Shape::ReleaseVersion => field.whole.as_deref().or(field.example.as_deref())
            .is_some_and(|value| goal::release_field(&goal::key_words(leaf(&field.path)), value)),
        Shape::Plain => false,
    }
}

const I18N_ANCESTOR_EXACT: [&str; 7] = ["i18n", "l10n", "intl", "translations", "localization", "localizations", "locales"];
const I18N_BUNDLE_QUALIFIERS: [&str; 10] = ["context", "bundle", "resources", "resource", "dict", "dictionary", "catalog", "messages", "strings", "map"];

/// The page's own registrable domain label (`"acme"` from `https://www.acme.example/...`): a plain goal word matching
/// the site's own name tells where to look, not which metadata or translation keys to fill the reply with ahead of the
/// asked field.
fn site_label(page: &str) -> Option<String> {
    let host = url::Url::parse(page).ok()?.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    let domain = psl::domain_str(&host)?;
    let label = domain.split('.').next()?;
    (label.chars().count() >= 2 && label.chars().any(char::is_alphabetic)).then(|| label.to_string())
}

/// Whether `path` sits inside an i18n/translation resource subtree (`translationContext.i18n.translations.resources.*`,
/// `i18nBundle.*`, `locales.*`). Inspects ancestor keys before the leaf so a record's own localized-name leaf
/// (`nameLocalized.localizedStringWithTranslationPreference`) is never treated as a translation bundle.
fn is_i18n_path(path: &str) -> bool {
    let ks = keys(path);
    if ks.len() < 2 {
        return false;
    }
    ks[..ks.len() - 1].iter().any(|k| {
        let words = name_words(k);
        words.iter().any(|w| I18N_ANCESTOR_EXACT.contains(&w.as_str()))
            || (words.iter().any(|w| w == "translation") && words.iter().any(|w| I18N_BUNDLE_QUALIFIERS.contains(&w.as_str())))
    })
}

fn goal_wants_i18n(goal_text: &str) -> bool {
    goal_text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .flat_map(name_words)
        .any(|w| matches!(w.as_str(), "i18n" | "l10n" | "intl" | "translation" | "translations" | "translate" | "locale" | "locales" | "localization" | "localizations" | "language" | "languages" | "lang" | "langs"))
}

/// Whether `path` sits inside an HTTP request-envelope subtree (`requestContext.headers.*`, `headers.*`) echoed into
/// SSR page state rather than the thing's own data.
fn is_request_meta(path: &str) -> bool {
    let ks = keys(path);
    if ks.len() < 2 {
        return false;
    }
    ks[..ks.len() - 1].iter().any(|k| {
        let words = name_words(k);
        words.iter().any(|w| w == "headers") || (words.iter().any(|w| w == "request") && words.iter().any(|w| w == "context"))
    })
}

/// For a goal about one thing, the fields of that thing's own record the goal names, and the record's name. The record
/// is an object outside every list that holds, as a value of its own, what the route was asked (`id: "tt0111161"`), or
/// the last piece of its page's address when it was asked nothing; of several, the one holding most of the goal's
/// distinct non-site fields, and of those the deepest (the record itself before the page around it). Its own fields are
/// those with no list between it and them: the lists beside it (the titles like it, each with a rating of its own) and
/// inside it (its videos) are other things. Nothing when no record names the thing, or the one that does holds none of
/// the goal's fields.
fn things_own(usable: &[&Field], wanted: &[goal::Field], asked: &[String], page: &str) -> Vec<String> {
    let things: Vec<String> = if asked.is_empty() { goal::thing_of(page).into_iter().collect() } else { asked.to_vec() };
    let things: Vec<&str> = things.iter().map(|t| t.trim()).filter(|t| t.chars().count() >= 3).collect();
    let outside = |f: &Field| !f.path.contains("[]") && !f.path.contains("{}");
    let names_it = |f: &Field| f.whole.as_deref().or(f.example.as_deref()).is_some_and(|v| things.iter().any(|t| v.trim().eq_ignore_ascii_case(t)));
    let mut records: Vec<&str> = usable.iter().filter(|f| outside(f) && names_it(f)).map(|f| parent(&f.path).unwrap_or("")).collect();
    records.dedup();
    let site = site_label(page);
    let primary_wanted: Vec<&goal::Field> = wanted
        .iter()
        .filter(|w| w.shape != Shape::Plain || !site.as_deref().is_some_and(|s| exact_word(s, &w.word)))
        .collect();
    let own = |r: &str| -> Vec<&Field> {
        usable.iter().copied().filter(|f| outside(f) && (r.is_empty() || under(&f.path, r)) && f.path != r).collect()
    };
    let rest = |f: &Field, r: &str| -> String { if r.is_empty() { f.path.clone() } else { f.path[r.len() + 1..].to_string() } };
    let named_for = |r: &str, active: &[&goal::Field]| -> (usize, Vec<&Field>) {
        let fields = own(r);
        let mut buckets: Vec<Vec<&Field>> = Vec::with_capacity(active.len());
        let mut content_words = 0usize;
        for w in active {
            let mut by_word: Vec<&Field> = fields
                .iter()
                .copied()
                .filter(|f| f.kind != "long text" && keys(&rest(f, r)).iter().any(|k| name_words(k).iter().any(|x| same_word(x, &w.word))))
                .collect();
            if by_word.iter().any(|f| f.kind != "true/false") {
                by_word.retain(|f| f.kind != "true/false");
            }
            if by_word.iter().any(|f| keys(&rest(f, r)).iter().any(|k| name_words(k).iter().any(|x| exact_word(x, &w.word)))) {
                by_word.retain(|f| keys(&rest(f, r)).iter().any(|k| name_words(k).iter().any(|x| exact_word(x, &w.word))));
            }
            let mut seen_w: std::collections::HashSet<&str> = by_word.iter().map(|f| f.path.as_str()).collect();
            for f in fields.iter().copied().filter(|f| f.kind != "long text" && looks_like(f, w.shape)) {
                if seen_w.insert(f.path.as_str()) {
                    by_word.push(f);
                }
            }
            if by_word.is_empty() {
                continue;
            }
            // Prefer real data over echoed HTTP request headers, leaf-key matches over ancestor-only matches,
            // non-`__typename` fields, and shallower fields within the record.
            by_word.sort_by_key(|f| {
                let leaf_match = name_words(leaf(&f.path)).iter().any(|x| same_word(x, &w.word)) || looks_like(f, w.shape);
                (is_request_meta(&f.path), leaf(&f.path) == "__typename", !leaf_match, keys(&rest(f, r)).len())
            });
            if by_word.iter().any(|f| !is_request_meta(&f.path)) {
                content_words += 1;
            }
            buckets.push(by_word);
        }
        // Interleave buckets round-robin so one noisy word cannot fill all MOST_DEFAULTS slots before the asked field.
        let mut out: Vec<&Field> = Vec::new();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let max_len = buckets.iter().map(Vec::len).max().unwrap_or(0);
        for idx in 0..max_len {
            for bucket in &buckets {
                if let Some(&f) = bucket.get(idx) {
                    if seen.insert(f.path.as_str()) {
                        out.push(f);
                    }
                }
            }
        }
        (content_words, out)
    };
    let all_wanted: Vec<&goal::Field> = wanted.iter().collect();
    let pick = |active: &[&goal::Field]| {
        records
            .iter()
            .copied()
            .map(|r| {
                let (covered, held) = named_for(r, active);
                (r, covered, held)
            })
            .filter(|(_, _, held)| !held.is_empty())
            .max_by_key(|(r, covered, _)| (*covered, keys(r).len()))
    };
    let Some((record, _, fields)) = pick(&primary_wanted).or_else(|| {
        (primary_wanted.len() < all_wanted.len()).then(|| pick(&all_wanted)).flatten()
    }) else {
        return Vec::new();
    };
    let mut out: Vec<String> = fields.iter().map(|f| f.path.clone()).collect();
    let mut names: Vec<&Field> = own(record)
        .into_iter()
        .filter(|f| !is_request_meta(&f.path) && can_name(f) && name_words(leaf(&f.path)).last().is_some_and(|w| NAMES.contains(&w.as_str())))
        .collect();
    names.sort_by_key(|f| keys(&rest(f, record)).len());
    let extra_names: Vec<String> = top_names(names.into_iter())
        .into_iter()
        .map(|f| f.path.clone())
        .filter(|p| !out.iter().any(|o| o == p))
        .collect();
    out.truncate(MOST_DEFAULTS.saturating_sub(extra_names.len()));
    out.extend(extra_names);
    out.truncate(MOST_DEFAULTS);
    out
}

/// The fields a call hands back by default, for a route that does `goal` and was asked `asked` (its inputs' values):
/// every field the goal names, by a key of its path or, for a field with a look of its own (a price, a link, a day),
/// by values of that look; then each matching record's name; then what says back the caller's search. An answer the
/// goal names nothing in hands back the first fields of its records, so a call is never empty by default.
pub fn defaults(fields: &[Field], goal_text: &str, asked: &[String]) -> Vec<String> {
    defaults_on(fields, goal_text, asked, "")
}

/// `defaults`, for a route learned on `page`: the lists that lead back to it (`menus_of`) are not read.
pub fn defaults_on(fields: &[Field], goal_text: &str, asked: &[String], page: &str) -> Vec<String> {
    let wanted = goal::fields(goal_text);
    let asked: Vec<String> = asked.iter().map(|a| a.to_lowercase()).filter(|a| a.chars().count() >= 2).collect();
    let mut menus = url::Url::parse(page).map(|p| menus_of(fields, &p)).unwrap_or_default();
    menus.extend(chrome_menus_of(fields, goal_text, &wanted));
    let in_a_menu = |f: &Field| menus.iter().any(|m| f.path.starts_with(m.as_str()));
    // A record's field said again with markup added (`copies`) is that field, not another: it is no default unless the
    // goal asks for it by a word of its own. It says the search back, so it was kept ahead of the record's other fields.
    let copied: Vec<MarkedCopy> = copies(fields).into_iter().filter(|c| !asked_for_copy(c, &wanted)).collect();
    let a_copy = |f: &Field| copied.iter().any(|c| under(&f.path, &c.part));
    let usable: Vec<&Field> =
        fields.iter().filter(|f| f.kind != "empty" && f.kind != "object" && (f.kind != "address" || goal_says(goal_text, &f.path)) && !in_a_menu(f) && !a_copy(f)).collect();
    let usable: Vec<&Field> = if !goal_wants_i18n(goal_text) && usable.iter().any(|f| !is_i18n_path(&f.path)) {
        usable.into_iter().filter(|f| !is_i18n_path(&f.path)).collect()
    } else {
        usable
    };
    if goal::wants_one(goal_text) {
        let own = things_own(&usable, &wanted, &asked, page);
        if !own.is_empty() {
            return own;
        }
    }
    let mut keep: Vec<&str> = Vec::new();
    // An answer with a list of records answers with them: the richest such list is its answer, and what sits outside
    // every list (the request said back, the session, settings) is about the call. For a search, the richest list whose
    // records say back what was asked, anywhere inside them: a page's state holds bigger lists beside its results (a
    // catalog of every category, a filter's every brand), and the biggest was taken for the answer while the results
    // went unread. A record's words may sit deep in its parts (a card's `infoFields[].fields[].paragraph.text`): every
    // list on the way down to them says the search back. A filter-state list that echoes the search string while
    // holding none of the goal's asked fields (or none of its shaped money/date/version fields) must not hijack
    // `main_list` away from a multi-record results list that holds them.
    let says_back = |f: &Field| !asked.is_empty() && f.whole.as_deref().or(f.example.as_deref()).is_some_and(|e| asked.iter().any(|a| e.to_lowercase().contains(a.as_str())));
    let saying: std::collections::HashSet<&str> = usable.iter().filter(|f| says_back(f)).flat_map(|f| lists_on_the_way(&f.path)).collect();
    let mut list_stats: std::collections::HashMap<&str, (usize, bool)> = std::collections::HashMap::new();
    let mut list_wanted_mask: std::collections::HashMap<&str, u64> = std::collections::HashMap::new();
    for f in &usable {
        let rec = records_of(&f.path);
        if !rec.is_empty() {
            let entry = list_stats.entry(rec).or_insert((0, true));
            entry.0 += 1;
            entry.1 &= f.sole;
        }
        let mut mask = 0u64;
        for (bit, w) in wanted.iter().take(64).enumerate() {
            if holds(f, w) {
                mask |= 1u64 << bit;
            }
        }
        if mask != 0 {
            for l in lists_on_the_way(&f.path) {
                *list_wanted_mask.entry(l).or_default() |= mask;
            }
        }
    }
    let multi_lists: std::collections::HashSet<&str> = list_stats
        .iter()
        .filter(|(l, (_, sole))| !*sole && list_stats.iter().filter(|(m, _)| m.starts_with(*l)).map(|(_, (n, _))| *n).sum::<usize>() >= 3)
        .map(|(l, _)| *l)
        .collect();
    let shaped_mask: u64 = wanted
        .iter()
        .take(64)
        .enumerate()
        .filter(|(_, w)| matches!(w.shape, Shape::Money | Shape::Date | Shape::ReleaseVersion))
        .fold(0u64, |acc, (bit, _)| acc | (1u64 << bit));
    let all_shaped: std::collections::HashSet<&str> = if shaped_mask != 0 {
        multi_lists.iter().copied().filter(|l| (list_wanted_mask.get(l).copied().unwrap_or(0) & shaped_mask) != 0).collect()
    } else {
        std::collections::HashSet::new()
    };
    let all_wanted: std::collections::HashSet<&str> =
        multi_lists.iter().copied().filter(|l| list_wanted_mask.get(l).copied().unwrap_or(0) != 0).collect();
    let main_list = if !all_shaped.is_empty() {
        let saying_shaped: std::collections::HashSet<&str> = saying.iter().copied().filter(|l| all_shaped.contains(l)).collect();
        richest_list_of(&usable, Some(&saying_shaped))
            .or_else(|| richest_list_of(&usable, Some(&all_shaped)))
            .or_else(|| richest_list(&usable))
    } else if !all_wanted.is_empty() {
        let saying_wanted: std::collections::HashSet<&str> = saying.iter().copied().filter(|l| all_wanted.contains(l)).collect();
        richest_list_of(&usable, Some(&saying_wanted))
            .or_else(|| richest_list_of(&usable, Some(&all_wanted)))
            .or_else(|| richest_list(&usable))
    } else {
        richest_list_of(&usable, Some(&saying)).or_else(|| richest_list(&usable))
    };
    // A look the goal asks for is the record's own: the nearest such field to the record's top, a list on the way
    // counted as a step down. A record's parts (each artist's pictures, each presale's start and end) have that look
    // too, and taken with it they filled the reply, which was then cut short of the records the page lists.
    // Of the fields that could be it, those whose values differ from record to record: one the same in every record (the
    // time a forecast was issued, beside each day's own date) is the list's, and nearest of all it took the record's
    // place. The nearest, and whether it is one that varies.
    #[derive(Clone, Copy)]
    enum Near {
        OwnVarying(usize),
        PartVarying(usize),
        AnyNonZero(usize),
        Any(usize),
    }
    let is_zero = |f: &Field| {
        f.example.as_deref().is_some_and(|e| {
            if f.kind == "number" {
                e.replace(',', "").parse::<f64>().is_ok_and(|n| n == 0.0)
            } else if f.kind == "money" {
                e.chars().any(|c| c.is_ascii_digit()) && e.chars().filter(|c| c.is_ascii_digit()).all(|c| c == '0')
            } else {
                false
            }
        })
    };
    let nearest_of = |candidates: Vec<&&Field>, list: &str, prefer_non_zero: bool| -> Option<Near> {
        let min_steps = |it: Vec<&&Field>| it.into_iter().map(|f| steps_down(&f.path[list.len()..])).min();
        // Prefer a record's own varying field first (a part's photo time varies from part to part). For money fields,
        // when every direct field is zero (an all-zero placeholder like `averagePricePerNight: 0`), prefer a varying
        // price in a part (`blocks[].finalPrice.amount`). When nothing varies, stay at the shallowest depth (tie-breaking
        // same-depth non-zero over zero) so a real zero `price: 0` is never replaced by a deeper `original.price: 180`.
        let own_varying: Vec<&&Field> = candidates.iter().copied().filter(|f| f.varies && records_of(&f.path) == list).collect();
        if let Some(n) = min_steps(own_varying) {
            return Some(Near::OwnVarying(n));
        }
        if prefer_non_zero {
            let own: Vec<&&Field> = candidates.iter().copied().filter(|f| records_of(&f.path) == list).collect();
            if own.is_empty() || own.iter().all(|f| is_zero(f)) {
                let part_varying: Vec<&&Field> = candidates.iter().copied().filter(|f| f.varies).collect();
                if let Some(n) = min_steps(part_varying) {
                    return Some(Near::PartVarying(n));
                }
            }
        }
        let min = min_steps(candidates.clone())?;
        if prefer_non_zero && candidates.iter().any(|f| !is_zero(f) && steps_down(&f.path[list.len()..]) == min) {
            return Some(Near::AnyNonZero(min));
        }
        Some(Near::Any(min))
    };
    let nearest = |shape: Shape, list: &str| {
        nearest_of(usable.iter().filter(|f| looks_like(f, shape) && f.path.starts_with(list)).collect(), list, shape == Shape::Money)
    };
    let by_word = |f: &Field, word: &str| requested_text(f, word).unwrap_or_else(|| names(&f.path, word));
    // A word for what a thing costs is measured by the amounts it names: a code beside them (`priceGroup: "00"`) sits
    // nearer the record's top, and taken for the nearest it shut the amount itself (`prices.base.value`) out.
    let an_amount = |f: &Field| {
        f.kind == "number" || f.kind == "money" || f.example.as_deref().is_some_and(|e| e.replace(',', "").parse::<f64>().is_ok() && !(e.len() > 1 && e.starts_with('0') && !e.starts_with("0.")))
    };
    let nearest_named = |w: &goal::Field, list: &str| -> (Option<Near>, Option<Near>, bool) {
        let money = w.shape == Shape::Money;
        let mut cands: Vec<&&Field> = usable.iter().filter(|f| f.path.starts_with(list) && by_word(f, &w.word) && (!money || an_amount(f))).collect();
        let non_bool_only = cands.iter().any(|f| f.kind != "true/false");
        if non_bool_only {
            cands.retain(|f| f.kind != "true/false");
        }
        let has_alias = cands.iter().any(|f| !exact_names(&f.path, &w.word));
        let exact_near = if has_alias {
            let has_own = cands.iter().any(|f| records_of(&f.path) == list);
            let exact_cands: Vec<&&Field> = cands
                .iter()
                .copied()
                .filter(|f| exact_names(&f.path, &w.word) && (records_of(&f.path) == list || !has_own))
                .collect();
            (!exact_cands.is_empty()).then(|| nearest_of(exact_cands, list, money)).flatten()
        } else {
            None
        };
        (nearest_of(cands, list, money), exact_near, non_bool_only)
    };
    let nearest_ok = |f: &Field, found: Option<Near>, list: &str| match found {
        Some(Near::OwnVarying(n)) => f.varies && records_of(&f.path) == list && steps_down(&f.path[list.len()..]) <= n,
        Some(Near::PartVarying(n)) => f.varies && steps_down(&f.path[list.len()..]) <= n,
        Some(Near::AnyNonZero(n)) => !is_zero(f) && steps_down(&f.path[list.len()..]) <= n,
        Some(Near::Any(n)) => steps_down(&f.path[list.len()..]) <= n,
        None => true,
    };
    // Precompute per-wanted-word summaries once (O(|wanted| * |usable|)) rather than rescanning `usable` per field.
    let wanted_cache: Vec<_> = wanted
        .iter()
        .map(|w| {
            let in_list = main_list.map(|list| (nearest_named(w, list), nearest(w.shape, list)));
            let non_bool_beside = main_list.is_some()
                && usable.iter().any(|g| {
                    g.kind != "true/false"
                        && records_of(&g.path).is_empty()
                        && requested_text(g, &w.word).unwrap_or_else(|| name_words(leaf(&g.path)).iter().any(|k| same_word(k, &w.word)))
                });
            let non_bool_other = usable.iter().any(|g| {
                g.kind != "true/false"
                    && !(main_list.is_some() && records_of(&g.path).is_empty())
                    && by_word(g, &w.word)
            });
            (w, in_list, non_bool_beside, non_bool_other)
        })
        .collect();
    for f in &usable {
        let figure = f.kind == "number" || f.kind == "money" || f.example.as_deref().is_some_and(|e| e.replace(',', "").parse::<f64>().is_ok());
        // Outside the records, in an answer that has them, a key above the field names nothing: `request.search.root`
        // is no field of a search's.
        let beside = main_list.is_some() && records_of(&f.path).is_empty();
        let in_main = main_list.filter(|l| f.path.starts_with(*l));
        let by_name = wanted_cache.iter().any(|&(w, in_list, non_bool_beside, non_bool_other)| {
            let named = if beside { requested_text(f, &w.word).unwrap_or_else(|| name_words(leaf(&f.path)).iter().any(|k| same_word(k, &w.word))) } else { by_word(f, &w.word) };
            // A word the goal asks for is the record's own field too: the nearest the word names, not each part's.
            let own = named
                && match (in_main, in_list) {
                    (Some(list), Some(((found, exact_near, non_bool_only), _))) => {
                        (!non_bool_only || f.kind != "true/false")
                            && (nearest_ok(f, found, list) || (exact_near.is_some() && exact_names(&f.path, &w.word) && nearest_ok(f, exact_near, list)))
                    }
                    _ => {
                        let non_bool = if beside { non_bool_beside } else { non_bool_other };
                        !non_bool || f.kind != "true/false"
                    }
                };
            own || (w.now && figure && traded(&f.path))
        });
        let by_look = wanted_cache.iter().any(|&(w, in_list, _, _)| {
            looks_like(f, w.shape)
                && match (in_main, in_list) {
                    (Some(list), Some(((named_near, _, _), shape_near))) => {
                        nearest_ok(f, shape_near, list)
                            && !(w.shape == Shape::Money
                                && is_zero(f)
                                && matches!(named_near, Some(Near::OwnVarying(_) | Near::AnyNonZero(_) | Near::PartVarying(_))))
                    }
                    _ => true,
                }
        });
        if (by_name || by_look) && (f.kind != "long text" || wanted.iter().any(|w| requested_text(f, &w.word) == Some(true))) {
            keep.push(&f.path);
        }
    }
    // An answer the goal names nothing in, with a text of its own at its top (a page's text, an article's body), says
    // what it says there: that text is handed back, cut to fit the reply, with the rest. A page read whose state
    // didn't hold the page (`page::read`) answers with its text.
    if keep.is_empty() {
        keep.extend(usable.iter().filter(|f| f.kind == "long text" && records_of(&f.path).is_empty()).map(|f| f.path.as_str()));
    }
    // What says back the search: a record's name for it. Outside any list, in an answer with records, it is the request
    // said back.
    for f in &usable {
        let a_record = main_list.is_none() || !records_of(&f.path).is_empty();
        let says = |e: &str| asked.iter().any(|a| e.to_lowercase().contains(a.as_str()));
        if a_record && f.kind != "long text" && f.whole.as_deref().or(f.example.as_deref()).is_some_and(says) {
            keep.push(&f.path);
        }
    }
    // The records come back with their names, whatever else was kept.
    if let Some(list) = main_list {
        if !keep.is_empty() {
            let named = NAMES.iter().filter_map(|n| usable.iter().copied().filter(|f| records_of(&f.path) == list && can_name(f) && name_words(leaf(&f.path)).last().is_some_and(|w| w == n)).min_by_key(|f| name_rank(f)));
            keep.extend(top_names(named).into_iter().map(|f| f.path.as_str()));
        }
    }
    // A record that carries a price says it beside its name: a list of things with prices is read by what each is and
    // what it costs, whether or not the goal's words name a price (a search of homes handed back each home's title and
    // rating, and no price). The record's own, shallowest one; a goal that names a price has already kept its own.
    if let Some(list) = main_list {
        let has_price = |p: &str| p.starts_with(list) && usable.iter().any(|f| f.path == p && priced(f));
        if !keep.is_empty() && !keep.iter().any(|p| has_price(p)) {
            // The record's own price, or its parts' when the record keeps it in one (a flight's fare under its
            // policies): a varying, non-zero price before a constant or zero placeholder, then fewest keys down.
            if let Some(f) = usable
                .iter()
                .filter(|f| f.path.starts_with(list) && priced(f))
                .min_by_key(|f| (!f.varies, is_zero(f), records_of(&f.path) != list, keys(&f.path[list.len()..]).len()))
            {
                keep.push(&f.path);
            }
        }
    }
    // A record that names itself only by an id (`productCard.cgproductId`) says what it is in the text of its parts
    // (`infoFields[].fields[].paragraph.text`): the shallowest such text comes back with it, or every record reads as
    // a number and a price. The same for every list of records the reply keeps: a search's results kept by their links
    // alone came back as a column of addresses.
    let mut kept_lists: Vec<&str> = main_list.into_iter().chain(keep.iter().map(|p| records_of(p)).filter(|l| !l.is_empty())).collect();
    kept_lists.dedup();
    for list in kept_lists {
        let says_words = |f: &&Field| f.kind == "text" && f.example.as_deref().is_some_and(|e| e.chars().filter(|c| c.is_alphabetic()).count() >= 3);
        let kept_text = keep.iter().any(|p| p.starts_with(list) && usable.iter().any(|f| f.path == *p && says_words(f)));
        // Named by a word of its own (a ticker, a title), a record says what it is already.
        // An id or an address names a record without saying what it is.
        let a_name = keep.iter().any(|p| p.starts_with(list) && name_words(leaf(p)).last().is_some_and(|w| NAMES.contains(&w.as_str()) && !matches!(w.as_str(), "id" | "url" | "link")));
        if !keep.is_empty() && !kept_text && !a_name {
            if let Some(f) = usable.iter().filter(|f| f.path.starts_with(list) && f.path.len() > list.len() && says_words(f)).min_by_key(|f| depth_in(&f.path)) {
                keep.push(&f.path);
            }
        }
    }
    // The records the goal's fields sit in, and each one's name beside them.
    let mut lists: Vec<&str> = keep.iter().map(|p| records_of(p)).collect();
    lists.sort();
    lists.dedup();
    if keep.is_empty() {
        // Nothing named: the answer's main list (the one with most fields), else the answer itself. A list of records
        // as rich as the answer's top (a search's results beside its counts) is what it answers with.
        // A list of one record wraps the answer (`richest_list`): a list of several inside it is the answer's.
        let mut by_list: std::collections::BTreeMap<&str, (usize, bool)> = std::collections::BTreeMap::new();
        for f in &usable {
            let seen = by_list.entry(records_of(&f.path)).or_insert((0, true));
            seen.0 += 1;
            seen.1 &= f.sole;
        }
        let several = |l: &str, sole: bool| !l.is_empty() && !sole;
        let main = by_list
            .iter()
            .filter(|(l, (n, sole))| !by_list.iter().any(|(o, (m, other))| several(o, *other) && *m >= 3) || (several(l, *sole) && *n >= 3))
            .max_by_key(|(l, (n, _))| (*n, !l.is_empty(), std::cmp::Reverse(l.len())))
            .map(|(l, _)| *l)
            .unwrap_or("");
        lists = vec![main];
        // The record's own fields before its parts' (a price box's heading), each in the answer's order.
        let mut first: Vec<&&Field> = usable.iter().filter(|f| records_of(&f.path) == main && f.kind != "long text" && f.kind != "list").collect();
        first.sort_by_key(|f| depth_in(&f.path));
        keep.extend(first.into_iter().take(8).map(|f| f.path.as_str()));
    }
    // Two names at most: a title and a code (`title`, `ticker`) tell records apart; more is the record again.
    for list in &lists {
        let named = NAMES.iter().filter_map(|n| {
            usable.iter().copied().filter(|f| records_of(&f.path) == *list && can_name(f) && names_as(leaf(&f.path)).is_some_and(|w| w == *n)).min_by_key(|f| name_rank(f))
        });
        keep.extend(top_names(named).into_iter().map(|f| f.path.as_str()));
    }
    // Each once, at most the default count, best first: a field the goal names by its own key that holds an amount
    // (`priceInfo.price`), then one named by the key above it (`priceHistoryInfo.price1MonthAgo`), then a value that
    // only looks like money (a banner's "from $10"), then the records' names, then the rest the goal names; each in
    // the answer's order. A page's state names the goal's words in hundreds of labels before it gets to the price.
    let amount = |f: &Field| f.kind == "number" || f.kind == "money" || f.example.as_deref().is_some_and(|e| e.replace(',', "").parse::<f64>().is_ok());
    let own = |f: &Field, w: &str| name_words(leaf(&f.path)).iter().any(|x| same_word(x, w));
    let rank = |f: &Field| -> usize {
        let money_word = wanted.iter().filter(|w| w.shape == Shape::Money);
        let looked = wanted.iter().any(|w| looks_like(f, w.shape));
        let mut words = money_word.map(|w| w.word.as_str());
        // A price asked for as it is now: the key's own figure of the moment first, a figure over a span after.
        let span = |f: &Field| wanted.iter().any(|w| w.now) && goal::over_a_span(&name_words(leaf(&f.path)));
        let now = |f: &Field| wanted.iter().any(|w| w.now) && traded(&f.path);
        if amount(f) && !span(f) && (now(f) || wanted.iter().any(|w| w.shape == Shape::Money && own(f, &w.word))) {
            0
        } else if amount(f) && words.any(|w| names(&f.path, w)) {
            1
        } else if looked || (main_list.is_some_and(|l| f.path.starts_with(l)) && priced(f))
            || wanted.iter().any(|w| requested_text(f, &w.word) == Some(true)) {
            // A look the goal asked for, or what a record costs (`priced`): beside its name, ahead of the rest.
            2
        } else if NAMES.iter().any(|n| name_words(leaf(&f.path)).last().is_some_and(|w| w == n)) {
            3
        } else {
            4
        }
    };
    // Beside the answer's records, what sits outside them comes last: it fills what room is left. Outside means
    // outside the main list, whether in no list at all or in another one (a search's cities and airports beside its
    // flights): a goal's word in their keys filled every place before the records were reached.
    let aside = |f: &Field| main_list.is_some_and(|l| !f.path.starts_with(l));
    // Of a rank, a record's own fields before its parts' (`title` before `priceBox.heading.title`).
    let mut ranked: Vec<(bool, usize, usize, usize, &str)> =
        fields.iter().enumerate().filter(|(_, f)| keep.contains(&f.path.as_str())).map(|(i, f)| (aside(f), rank(f), depth_in(&f.path), i, f.path.as_str())).collect();
    ranked.sort();
    let mut out: Vec<String> = Vec::new();
    for (_, _, _, _, p) in ranked {
        if !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    }
    out.truncate(MOST_DEFAULTS);
    out
}

/// The defaults for a page read (`page::read`: title, state, text, links): `defaults` when they say back what the
/// caller asked, else, when the page's rendered text says it back, the page as it renders (title, text, links). A
/// page whose state is a scrap of config (a footer's links, a script's settings) renders its results in its text,
/// and a default cut from that scrap answers every search the same.
pub fn page_defaults(answer: &Value, defaults: Vec<String>, asked: &[String]) -> Vec<String> {
    let asked: Vec<String> = asked.iter().map(|a| a.trim().to_lowercase()).filter(|a| a.chars().count() >= 2).collect();
    let Some(text) = answer.get("text").and_then(Value::as_str).filter(|_| answer.get("title").is_some()) else { return defaults };
    if asked.is_empty() || defaults.is_empty() || answer.get("state").is_none_or(Value::is_null) {
        return defaults;
    }
    let says = |t: &str| asked.iter().any(|a| t.contains(a.as_str()));
    if says(&project(answer, &defaults).to_string().to_lowercase()) || !says(&text.to_lowercase()) {
        return defaults;
    }
    ["title", "text", "links"].map(String::from).to_vec()
}

/// A path read as keys and records: `items[].price` is `items`, each, `price`.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    Key(String),
    Each,
}

fn steps(path: &str) -> Vec<Step> {
    let mut out = Vec::new();
    if path == "." {
        return out;
    }
    for part in path.split('.') {
        let mut k = part;
        let mut marks = 0;
        while let Some(s) = k.strip_suffix("[]").or_else(|| k.strip_suffix("{}")) {
            k = s;
            marks += 1;
        }
        if !k.is_empty() {
            out.push(Step::Key(k.to_string()));
        }
        out.extend(std::iter::repeat_n(Step::Each, marks));
    }
    out
}

/// The shortest markup carried in a field that is read as a page: a snippet of formatting is a value.
const MARKUP_FIELD: usize = 2000;

/// `answer` with the markup its fields carry read as a page is read: a call may answer with its results drawn
/// already, a block of the page's own markup in one field (`{"output": {"html": "<div class=listing>…"}}`), and what
/// it lists is in that markup's text and links, not in the fields around it. Such a field becomes `{text, links}`,
/// as `page::read` gives them. Only markup long enough to be content that links somewhere: a formatted label, or a
/// block with no links in it, stays the text it is.
pub fn with_markup_read(answer: Value, base: &url::Url) -> Value {
    with_markup_read_at(answer, base).0
}

/// [`with_markup_read`], and the path of each field that was read, as a call's fields are written
/// (`output.results`): what the call drew is what it answers with, and a reply's defaults are its links.
pub fn with_markup_read_at(answer: Value, base: &url::Url) -> (Value, Vec<String>) {
    fn read_in(answer: Value, base: &url::Url, at: String, read_at: &mut Vec<String>) -> Value {
        match answer {
            Value::String(text) if text.len() >= MARKUP_FIELD && crate::page::is_markup("text/html", &text) => {
                let read = crate::page::read(&text, base);
                let links = read.get("links").and_then(Value::as_array).cloned().unwrap_or_default();
                if links.len() < 3 {
                    return Value::String(text);
                }
                let mut out = Map::new();
                out.insert("text".into(), read.get("text").cloned().unwrap_or(Value::Null));
                out.insert("links".into(), Value::Array(links));
                read_at.push(at);
                Value::Object(out)
            }
            Value::Array(items) => Value::Array(items.into_iter().map(|v| read_in(v, base, format!("{at}[]"), read_at)).collect()),
            Value::Object(members) => Value::Object(
                members
                    .into_iter()
                    .map(|(k, v)| {
                        let under = if at.is_empty() { k.clone() } else { format!("{at}.{k}") };
                        (k, read_in(v, base, under, read_at))
                    })
                    .collect(),
            ),
            other => other,
        }
    }
    let mut read_at = Vec::new();
    let read = read_in(answer, base, String::new(), &mut read_at);
    read_at.dedup();
    (read, read_at)
}

/// Whether `answer` is the frame of an answer with none of the records `fields` name: for every field that sits under
/// a list, the list it sits under is not there at all. A search that found nothing still answers with its list,
/// empty (`"results": []`); a page served without the data its script would fetch answers with the request's key
/// and nothing beneath it. A list that is there and empty, or reached through an empty list, is there. False where
/// no field sits under a list.
pub fn frame_without_records(answer: &Value, fields: &[String]) -> bool {
    fn there(v: &Value, path: &[Step]) -> bool {
        match path.split_first() {
            None => true,
            // A field named with its arguments left out (`search()`) is every key of that name, as `Tree::keep` reads it.
            Some((Step::Key(k), rest)) if k.ends_with("()") => v.as_object().is_some_and(|m| m.iter().any(|(held, x)| field_key(held) == *k && there(x, rest))),
            Some((Step::Key(k), rest)) => v.get(k).is_some_and(|x| there(x, rest)),
            Some((Step::Each, rest)) => match v {
                Value::Array(items) => items.is_empty() || items.iter().any(|x| there(x, rest)),
                Value::Object(members) => members.is_empty() || members.values().any(|x| there(x, rest)),
                _ => false,
            },
        }
    }
    // Each field's path as far as the last list it sits under, the list itself and not its records.
    let lists: Vec<Vec<Step>> = fields
        .iter()
        .map(|f| steps(f))
        .filter_map(|s| s.iter().rposition(|x| *x == Step::Each).map(|last| s[..last].to_vec()))
        .filter(|s| s.iter().any(|x| matches!(x, Step::Key(_))))
        .collect();
    !lists.is_empty() && !lists.iter().any(|list| there(answer, list))
}

#[derive(Default, Debug)]
struct Tree {
    whole: bool,
    keys: Vec<(String, Tree)>,
    each: Option<Box<Tree>>,
}

impl Tree {
    fn add(&mut self, steps: &[Step]) {
        match steps.split_first() {
            None => self.whole = true,
            Some((Step::Each, rest)) => self.each.get_or_insert_with(Default::default).add(rest),
            Some((Step::Key(k), rest)) => match self.keys.iter_mut().find(|(n, _)| n == k) {
                Some((_, t)) => t.add(rest),
                None => {
                    let mut t = Tree::default();
                    t.add(rest);
                    self.keys.push((k.clone(), t));
                }
            },
        }
    }

    fn keep(&self, v: &Value) -> Option<Value> {
        if self.whole {
            return Some(v.clone());
        }
        match v {
            Value::Object(map) => {
                let mut out = Map::new();
                if let Some(each) = &self.each {
                    for (k, x) in map {
                        if let Some(x) = each.keep(x) {
                            out.insert(k.clone(), x);
                        }
                    }
                }
                for (k, t) in &self.keys {
                    // A field named with its arguments left out (`search()`) is every key of that name.
                    if k.ends_with("()") {
                        for (held, x) in map.iter().filter(|(held, _)| field_key(held) == *k) {
                            if let Some(x) = t.keep(x) {
                                out.insert(held.clone(), x);
                            }
                        }
                    } else if let Some(x) = map.get(k).and_then(|x| t.keep(x)) {
                        out.insert(k.clone(), x);
                    }
                }
                (!out.is_empty()).then_some(Value::Object(out))
            }
            Value::Array(items) => {
                let each = self.each.as_deref()?;
                Some(Value::Array(items.iter().map(|i| each.keep(i).unwrap_or(Value::Null)).collect()))
            }
            _ => None,
        }
    }
}

/// `answer` with only the fields at `keep`, in the answer's own structure: lists keep every record, each with only
/// those fields. A path that names an object or a list keeps it whole. Nothing kept is `{}`.
pub fn project(answer: &Value, keep: &[String]) -> Value {
    if keep.iter().any(|k| k == ALL) {
        return answer.clone();
    }
    let mut tree = Tree::default();
    for k in keep {
        tree.add(&steps(k));
    }
    tree.keep(answer).unwrap_or_else(|| Value::Object(Map::new()))
}

/// What a call hands back of an answer, and what it left out: `returned` the paths kept, `more` every other field
/// (path, kind, a value), `whole` when the answer came back whole.
#[derive(Clone, Debug, Serialize)]
pub struct Shown {
    pub returned: Vec<String>,
    /// The fields left out, those beside the returned ones first, at most `MORE_LISTED`.
    pub more: Vec<Field>,
    /// How many fields were left out in all.
    pub more_total: usize,
    pub whole: bool,
    /// How to ask for more, when something was left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub add: Option<&'static str>,
    /// The parts of the records left out as another of their fields said again with markup added (`copies`), each by
    /// its path, so nothing is left out unsaid: the fields under them are not listed in `more`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<String>,
    /// The fields left out that the goal names (a price, a link, a date it asked for), each by its path, to name in
    /// `fields` on the next call: a reply that leaves one out says so, and is not the whole of what was asked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub goal_left_out: Vec<String>,
    /// How many of the goal's fields the answer holds, and how many of those `data` holds.
    #[serde(skip)]
    pub goal_held: (usize, usize),
}

impl Shown {
    /// Whether `data` holds none of the fields the goal names while the answer holds some: such a reply answers
    /// nothing that was asked, whatever it holds.
    pub fn answers_none_of_the_goal(&self) -> bool {
        self.goal_held.0 > 0 && self.goal_held.1 == 0
    }
}

/// The most left-out fields a reply lists.
pub const MORE_LISTED: usize = 20;

const ADD: &str = "data holds the fields in returned. To get others, call again with fields: the paths you want from more (a path ending in a list or an object brings all of it), or [\"*\"] for the whole answer.";

/// `ADD`, for a reply that left out copies.
const ADD_WITH_COPIES: &str = "data holds the fields in returned. To get others, call again with fields: the paths you want from more (a path ending in a list or an object brings all of it), or [\"*\"] for the whole answer. copies names parts that say a record's field again with markup added: name one in fields to have it back.";

/// `ADD`, for a reply that left out fields the goal names.
const ADD_GOAL: &str = "data holds the fields in returned, and not all the goal asks for: goal_left_out names the fields of the goal that data does not hold. To get them, call again with fields: the paths in goal_left_out with those in returned, or [\"*\"] for the whole answer.";

/// `ADD_GOAL`, for a reply that left out copies too.
const ADD_GOAL_WITH_COPIES: &str = "data holds the fields in returned, and not all the goal asks for: goal_left_out names the fields of the goal that data does not hold. To get them, call again with fields: the paths in goal_left_out with those in returned, or [\"*\"] for the whole answer. copies names parts that say a record's field again with markup added: name one in fields to have it back.";

/// The most paths `goal_left_out` names for one word of the goal.
const LEFT_OUT_PER_WORD: usize = 3;

/// Whether `f` holds what the goal's field `w` asks for: a key of its path names it, or its value has the look asked for
/// (a price, a link, a date).
fn holds(f: &Field, w: &goal::Field) -> bool {
    f.kind != "empty" && f.kind != "object" && (names(&f.path, &w.word) || names_the_list(&f.path, &w.word) || looks_like(f, w.shape) || requested_text(f, &w.word) == Some(true))
}

/// The records of `answer`'s lists that name one of `subject` (at the start of a word, any case), when some do and
/// some don't: a page for one thing (`/prices/bitcoin`) answered by a list of every thing gets back its own.
/// Lists that name none of them, or only them, are left as they are.
pub fn about(answer: &Value, subject: &[String]) -> Value {
    fn names(v: &Value, subject: &[String]) -> bool {
        let text = v.to_string().to_lowercase();
        subject.iter().any(|t| text.match_indices(t.as_str()).any(|(at, _)| at == 0 || !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)))
    }
    match answer {
        Value::Array(items) if items.len() >= 3 && items.iter().all(Value::is_object) => {
            let kept: Vec<Value> = items.iter().filter(|i| names(i, subject)).cloned().collect();
            if kept.is_empty() || kept.len() == items.len() {
                Value::Array(items.iter().map(|i| about(i, subject)).collect())
            } else {
                Value::Array(kept)
            }
        }
        Value::Array(items) => Value::Array(items.iter().map(|i| about(i, subject)).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), about(v, subject))).collect()),
        _ => answer.clone(),
    }
}

/// The most figures a page read's text hands back by default.
const MOST_FIGURES: usize = 8;

/// The lines of a page's text that are figures with a look of money, each after the line before it (its label).
fn figures(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut out: Vec<String> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if out.len() >= MOST_FIGURES {
            break;
        }
        if goal::money(l) && l.chars().count() <= SHORT_MONEY {
            let label = if i > 0 && !goal::money(lines[i - 1]) && lines[i - 1].chars().count() <= 60 { format!("{}: ", lines[i - 1]) } else { String::new() };
            out.push(format!("{label}{l}"));
        }
    }
    out.join("\n")
}

/// The part of `answer` a call hands back: the whole of it when it is small or `asked_for` holds `*`; else the
/// route's `defaults` and the fields the caller added in `asked_for`. A path the caller added that the answer
/// doesn't hold is kept anyway: the next answer may hold it.
pub fn shown(answer: &Value, defaults: &[String], asked_for: &[String]) -> (Value, Shown) {
    shown_for(answer, defaults, asked_for, "")
}

/// [`shown`], for a route that does `goal_text`: a default that sits in a copy of one of its record's fields with
/// markup added (`copies`) is left out, and the field it copies comes back in its place, unless the goal names the copy
/// by a word of its own or the caller asked for it. The copies left out are named in the reply's `copies`.
pub fn shown_for(answer: &Value, defaults: &[String], asked_for: &[String], goal_text: &str) -> (Value, Shown) {
    shown_for_read(answer, paths(answer), defaults, asked_for, goal_text)
}

// A zero summary can be a real release. Set it aside only when the same object
// supplies a nonzero release. Examples from different rows must never compete.
fn conflicting_releases(fields: &[Field]) -> std::collections::HashMap<String, String> {
    let mut releases = std::collections::HashMap::new();
    let mut zeros = Vec::new();
    for field in fields {
        if field.path.contains("[]") || field.path.contains("{}") || !looks_like(field, Shape::ReleaseVersion) {
            continue;
        }
        let parent = field.path.rsplit_once('.').map_or("", |(p, _)| p);
        if field.whole.as_deref().or(field.example.as_deref()) == Some("0.0.0") {
            zeros.push((parent, &field.path));
        } else {
            releases.entry(parent).or_insert(&field.path);
        }
    }
    zeros.into_iter().filter_map(|(parent, zero)| Some((zero.clone(), (*releases.get(parent)?).clone()))).collect()
}

fn small_answer(value: &impl serde::Serialize) -> bool {
    // The slice writer stops at the first byte that would force projection.
    let mut scratch = [0_u8; WHOLE_UNDER - 1];
    serde_json::to_writer(&mut &mut scratch[..], value).is_ok()
}

/// [`shown_for`], with the answer's fields already read (`paths`): a call reads them once to choose its defaults, and
/// a page's state takes hundreds of milliseconds to read.
pub fn shown_for_read(answer: &Value, all: Vec<Field>, defaults: &[String], asked_for: &[String], goal_text: &str) -> (Value, Shown) {
    // A page read off its rendered text (title, text, links, and no state) is its text: trimming it leaves nothing.
    let rendered = answer.get("text").is_some() && answer.get("title").is_some() && answer.get("state").is_none_or(Value::is_null);
    let wanted = goal::fields(goal_text);
    let conflicts = if wanted.iter().any(|w| w.shape == Shape::ReleaseVersion) {
        conflicting_releases(&all)
    } else {
        Default::default()
    };
    if rendered || asked_for.iter().any(|a| a == ALL) || defaults.is_empty() || (conflicts.is_empty() && small_answer(answer)) {
        return (answer.clone(), Shown { returned: vec![ALL.to_string()], more: Vec::new(), more_total: 0, whole: true, add: None, copies: Vec::new(), goal_left_out: Vec::new(), goal_held: (0, 0) });
    }
    let copied: Vec<MarkedCopy> = copies(&all).into_iter().filter(|c| !asked_for_copy(c, &wanted)).collect();
    let mut keep: Vec<String> = Vec::new();
    for d in defaults {
        let d = conflicts.get(d).unwrap_or(d);
        // A copy the caller asked for by its path is the caller's: it stays as asked, with nothing in its place.
        let stands_for = match copied.iter().find(|c| under(d, &c.part)).filter(|_| !asked_for.contains(d)) {
            Some(c) => original(c, d, &all),
            None => Some(d.clone()),
        };
        if let Some(p) = stands_for.filter(|p| !keep.contains(p)) {
            keep.push(p);
        }
    }
    // Defaults that are only copies, of fields the answer lacks, still come back: a call is never empty by default.
    if keep.is_empty() {
        keep = defaults.to_vec();
    }
    for a in asked_for {
        let a = a.trim();
        if !a.is_empty() && !keep.iter().any(|k| k == a) {
            keep.push(a.to_string());
        }
    }
    let mut kept = project(answer, &keep);
    // A page read keeps its text's figures, each beside the line that names it ("XRP Price: $1.24467"): its state
    // may round them (a FAQ's "$1.25").
    if let (Some(text), Value::Object(o)) = (answer.get("text").and_then(Value::as_str).filter(|_| answer.get("title").is_some()), &mut kept) {
        let figures = figures(text);
        if !keep.iter().any(|k| k == "text") && !figures.is_empty() {
            o.insert("text".into(), Value::String(figures));
        }
    }
    let covered = |p: &str| keep.iter().any(|k| p == k || p.starts_with(&format!("{k}.")) || p.starts_with(&format!("{k}[]")) || p.starts_with(&format!("{k}{{}}")));
    let lists: Vec<&str> = keep.iter().map(|k| records_of(k)).collect();
    // The copies left out are named once each, by their part, not field by field in `more`.
    let left_out: Vec<String> = copied.iter().map(|c| c.part.clone()).filter(|p| !covered(p)).collect();
    let in_a_copy = |p: &str| left_out.iter().any(|c| under(p, c));
    // Which of the goal's fields data holds, read before the rest of the answer's fields are listed.
    let in_data: Vec<bool> = wanted.iter().map(|w| all.iter().any(|f| covered(&f.path) && holds(f, w))).collect();
    let mut more: Vec<Field> = all.into_iter().filter(|f| !covered(&f.path) && f.kind != "empty" && !in_a_copy(&f.path)).collect();
    // The lists of records first: the ones that came back, then the richest, each record's name before its other
    // fields. Then what sits outside any list: an answer with a list of hits shows them here, however much it says about
    // the request first.
    let mut rich: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for f in &more {
        *rich.entry(records_of(&f.path).to_string()).or_default() += 1;
    }
    let named = |f: &Field| NAMES.iter().any(|n| name_words(leaf(&f.path)).last().is_some_and(|w| w == n));
    // Each field's place is worked out once, not at every comparison: a page's state has thousands of fields, and
    // sorting them by a key read afresh each time (its words split and lowered) took seconds of every reply.
    more.sort_by_cached_key(|f| {
        let list = records_of(&f.path);
        (list.is_empty(), !lists.contains(&list), std::cmp::Reverse(rich.get(list).copied().unwrap_or(0)), !named(f))
    });
    // What the goal asks for that the answer holds and data does not, by the paths that hold it, the record's own (the
    // shallowest) first: said, so a reply cut short of what was asked is never taken for all of it.
    let mut held_whole = 0;
    let mut held_kept = 0;
    let mut goal_left_out: Vec<String> = Vec::new();
    for (w, in_data) in wanted.iter().zip(in_data) {
        if in_data {
            held_whole += 1;
            held_kept += 1;
            continue;
        }
        let mut holding: Vec<&Field> = more.iter().filter(|f| holds(f, w)).collect();
        if holding.is_empty() {
            continue;
        }
        held_whole += 1;
        holding.sort_by_key(|f| (records_of(&f.path).is_empty(), depth_in(&f.path)));
        for f in holding.into_iter().take(LEFT_OUT_PER_WORD) {
            if !goal_left_out.contains(&f.path) {
                goal_left_out.push(f.path.clone());
            }
        }
    }
    let more_total = more.len();
    more.truncate(MORE_LISTED);
    let add = match (goal_left_out.is_empty(), left_out.is_empty()) {
        (true, true) => ADD,
        (true, false) => ADD_WITH_COPIES,
        (false, true) => ADD_GOAL,
        (false, false) => ADD_GOAL_WITH_COPIES,
    };
    (kept, Shown { returned: keep, more, more_total, whole: false, add: Some(add), copies: left_out, goal_left_out, goal_held: (held_whole, held_kept) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn bounded_answer_size_stops_at_the_encoded_limit() {
        use super::{small_answer, WHOLE_UNDER};
        use serde::ser::SerializeSeq;
        for n in [WHOLE_UNDER - 1, WHOLE_UNDER, WHOLE_UNDER + 1] {
            let mut text = "é\\\"".to_owned();
            text.push_str(&"x".repeat(n - serde_json::to_vec(&text).unwrap().len()));
            assert_eq!(small_answer(&text), n < WHOLE_UNDER);
        }
        struct Large;
        impl serde::Serialize for Large {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut seq = serializer.serialize_seq(None)?;
                seq.serialize_element(&"a".repeat(WHOLE_UNDER))?;
                panic!("size check visited data beyond the whole-answer limit");
            }
        }
        assert!(!small_answer(&Large));
    }

    #[test]
    fn release_projection_respects_conflicting_versions_and_explicit_reads() {
        use super::*;
        use serde_json::json;
        let goal = "latest published version of widget";
        let mut data = json!({"crate":{"default_version":"1.54.2","newest_version":"0.0.0","max_version":"0.0.0","num_versions":204},
                              "versions":[{"num":"1.54.2"}]});
        let chosen = ["crate.default_version", "crate.newest_version", "crate.max_version"].map(str::to_owned);
        for n in [WHOLE_UNDER * 2, 0] {
            data["description"] = json!("x".repeat(n));
            let (shown, _) = shown_for(&data, &chosen, &[], goal);
            assert_eq!(shown["crate"]["default_version"], "1.54.2");
            assert!(shown["crate"].get("newest_version").is_none(), "conflicting zero release shown: {}", shown["crate"]);
            assert!(shown["crate"].get("max_version").is_none());
            assert!(goal::holding(&shown, &goal::fields(goal), &[]).has_shapes());
            assert_eq!(shown_for(&data, &chosen, &["crate.max_version".into()], goal).0["crate"]["max_version"], "0.0.0");
            assert_eq!(shown_for(&data, &chosen, &[ALL.to_string()], goal).0, data);
            assert_eq!(shown_for(&data, &chosen, &[], "package details").0["crate"]["max_version"], "0.0.0");
        }
        let only = json!({"crate":{"max_version":"0.0.0"}, "other":{"default_version":"1.0.0"}});
        assert_eq!(shown_for(&only, &chosen, &[], goal).0, only);
    }

    #[test]
    fn a_release_read_returns_the_version_field_after_projection() {
        use super::*;
        use serde_json::json;

        let goal_text = "get the latest published version of widget";
        for mut answer in [
            json!({"tag":"2.34.2", "published_at":"2026-11-26"}),
            json!({"tag_name":"v2.34.2", "published_at":"2026-11-26"}),
            json!({"package":{"name":"widget", "max_stable_version":"2.34.2"}, "versions":[{"num":"2.33.0"}]}),
        ] {
            answer["description"] = json!("Further information. ".repeat(WHOLE_UNDER));
            let all = paths(&answer);
            let chosen = defaults_on(&all, goal_text, &[], "https://registry.example/widget");
            let (shown, _) = shown_for_read(&answer, all, &chosen, &[], goal_text);
            assert!(goal::holding(&shown, &goal::fields(goal_text), &[]).has_shapes(), "the projected reply lost the release: {chosen:?}");
        }
    }

    /// A goal for one thing (`IMDb rating of The Shawshank Redemption`), asked with the thing's id (`tt0111161`), is
    /// answered by the record that names it (`aboveTheFoldData`, `id: "tt0111161"`): its own rating, not the richest list
    /// beside it, the twelve titles like it, each with a rating of its own (8.6 came back for a 9.3). Asked another
    /// title, the same route answers with that one's own. Steve, UNB-300; the answer is a cut of the title page's state
    /// as the route read it.
    #[test]
    fn a_goal_for_one_thing_hands_back_the_things_own_fields_not_a_list_beside_it() {
        let text = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/answers/title-state-and-titles-like-it.json")).unwrap();
        let answer: Value = serde_json::from_str(&text).unwrap();
        let goal = "IMDb rating of The Shawshank Redemption";
        let page = "https://www.imdb.com/title/tt0111161/";
        let chosen = defaults_on(&paths(&answer), goal, &["title".into(), "tt0111161".into()], page);
        assert!(chosen.iter().any(|p| p == "props.pageProps.aboveTheFoldData.ratingsSummary.aggregateRating"), "{chosen:?}");
        assert!(!chosen.iter().any(|p| p.contains("moreLikeThisTitles") || p.contains("[]")), "{chosen:?}");
        assert_eq!(project(&answer, &chosen)["props"]["pageProps"]["aboveTheFoldData"]["ratingsSummary"]["aggregateRating"], 9.3);
        // The same route, asked for another title: its state names that one, and its own record answers.
        let mut other = answer.clone();
        other["props"]["pageProps"]["aboveTheFoldData"]["id"] = "tt0068646".into();
        let chosen = defaults_on(&paths(&other), goal, &["title".into(), "tt0068646".into()], page);
        assert!(chosen.iter().any(|p| p == "props.pageProps.aboveTheFoldData.ratingsSummary.aggregateRating"), "{chosen:?}");
        // An answer whose only records of the thing sit in a list is read as before, by its lists.
        let mut listed = answer.clone();
        let props = listed["props"]["pageProps"].as_object_mut().unwrap();
        props.remove("aboveTheFoldData");
        props.remove("tconst");
        listed.as_object_mut().unwrap().remove("query");
        let chosen = defaults_on(&paths(&listed), goal, &["title".into(), "tt0111161".into()], page);
        assert!(chosen.iter().any(|p| p.contains("moreLikeThisTitles")), "{chosen:?}");
        // A goal for several things is read by its lists, whatever names the page's own thing.
        let chosen = defaults_on(&paths(&answer), "list titles like The Shawshank Redemption with rating", &["title".into(), "tt0111161".into()], page);
        assert!(chosen.iter().any(|p| p.contains("moreLikeThisTitles")), "{chosen:?}");
    }

    /// A shop's search for `dress`: each product's name is a description longer than an example, with the word past the
    /// cut, beside its brand. The description says the search back, so it comes back by default, not only the brand.
    /// A record that names itself only by an id says what it is in its parts' text, which comes back with it.
    #[test]
    fn a_record_named_only_by_an_id_comes_back_with_its_text() {
        let card = |id: &str, name: &str, price: &str| serde_json::json!({"productCard": {"cgproductId": id, "price": price, "infoFields": [{"fields": [{"paragraph": {"text": name}}]}]}});
        let answer = serde_json::json!({"results": [card("P1", "iPhone 15 128GB", "876.33"), card("P2", "iPhone 15 Pro", "999.00"), card("P3", "iPhone 15 Plus", "905.00")]});
        let chosen = defaults(&paths(&answer), "search listings with titles and prices", &["iphone 15".to_string()]);
        assert!(chosen.iter().any(|p| p.ends_with("paragraph.text")), "{chosen:?}");
    }

    /// An id-keyed map of alike products (a storefront grid's `components`, keyed by product id) is read as records:
    /// the name and price come back for a "products with name and price" goal, not the page's shell.
    #[test]
    fn an_id_keyed_map_of_products_answers_with_name_and_price() {
        let product = |name: &str, price: &str| serde_json::json!({
            "identifier": {"id": name}, "name": name, "type": "Wear",
            "pricing": {"price": price, "currency": "SGD"},
            "media": [{"asset": {"url": "https://img.example/x.jpg"}}]
        });
        let answer = serde_json::json!({"components": {
            "584710805": product("CROPPED LACE T-SHIRT", "29.90"),
            "584710806": product("LINEN SHIRT", "49.90"),
            "584710807": product("WOOL COAT", "99.90"),
            "584710808": product("COTTON HAT", "19.90"),
            "584710809": product("SILK SCARF", "15.90"),
            "584710810": product("ANKLE SOCKS", "9.90")
        }});
        let chosen = defaults(&paths(&answer), "t-shirt products with name and price", &["t-shirt".to_string()]);
        assert!(chosen.iter().any(|p| p.ends_with("name")), "product name comes back: {chosen:?}");
        assert!(chosen.iter().any(|p| p.contains("pricing")), "product price comes back: {chosen:?}");
    }

    #[test]
    fn a_record_says_the_search_back_past_the_example_cut() {
        let products: Vec<serde_json::Value> = (0..12)
            .map(|n| serde_json::json!({ "id": 200000 + n, "brandName": "ASOS DESIGN", "description": format!("ASOS DESIGN satin bias cut midi slip dress in shade {n}"), "price": { "current": { "text": format!("£{n}.00") } } }))
            .collect();
        let answer = serde_json::json!({ "search": { "products": products, "itemCount": 2000 } });
        // A goal that names the price keeps it, so what else comes back is what says the search back, and the brand.
        let chosen = defaults(&paths(&answer), "search ASOS products with their price", &["dress".to_string()]);
        assert!(chosen.iter().any(|p| p == "search.products[].description"), "{chosen:?}");
    }

    use super::*;

    /// A search's answer that describes its filters at length, each leading back to the page, beside results known only
    /// by an id and an image. The filters held more fields and said the search back, so a caller asking for the results
    /// got the filters. What leads back to the page is its menu; what it found is the answer, however little it says.
    #[test]
    fn a_list_that_leads_back_to_the_page_is_its_menu_not_its_records() {
        let page = "https://pics.example/search/pins/?q=kitchen";
        let chip = |label: &str| {
            json!({ "id": "1", "display": { "text": label, "icon": 3, "color": "#111", "border": "#222", "hover": "#333" },
                    "action": { "feed_url": format!("https://pics.example/search/pins/?rs=guide&source=one_bar&q=kitchen%20{label}"), "title": label, "query": format!("kitchen {label}"),
                                "filters": [{ "id": "2", "action": { "feed_url": "/search/videos/?q=kitchen&rs=filter", "id": "3" } }] },
                    "aux": { "entered_query": "kitchen", "label": label, "pos": 1, "rs": "guide", "type": "GUIDE" } })
        };
        let pin = |n: u32| json!({ "id": format!("e1_{n}"), "type": "pin", "images": { "orig": { "width": 1, "height": 2, "url": format!("https://img.example/{n}.jpg") } } });
        let chips: Vec<Value> = ["cabinets", "tiles", "taps"].into_iter().map(chip).collect();
        let pins: Vec<Value> = (0..25).map(pin).collect();
        let answer = json!({ "data": { "modules": chips, "results": pins, "guides": [{ "term": "kitchen ideas" }, { "term": "kitchen tiles" }] } });
        let d = defaults_on(&paths(&answer), "search pins", &["kitchen".into()], page);
        assert!(d.iter().any(|f| f == "data.results[].id"), "{d:?}");
        assert!(d.iter().any(|f| f.starts_with("data.results[].images")), "{d:?}");
        assert!(d.iter().any(|f| f == "data.guides[].term"), "what says back the search stays: {d:?}");
        assert!(!d.iter().any(|f| f.contains("modules")), "{d:?}");
    }

    /// Only a way back to the page is a menu. A product's link carries the search on another path, and a record's link on
    /// the page's own path carries none of it: both are records, and an address with nothing asked says nothing.
    #[test]
    fn a_link_is_a_way_back_only_on_the_pages_path_still_asking_what_it_asked() {
        let page = url::Url::parse("https://shop.example/s?k=lamp").unwrap();
        assert!(asks_the_page_again("/s?k=lamp&page=2", &page));
        assert!(asks_the_page_again("/s/?k=brass%20lamp&rh=color", &page));
        assert!(asks_the_page_again("https://shop.example/s?k=lamp+shade", &page));
        assert!(!asks_the_page_again("/dp/B0001?keywords=lamp&qid=1", &page), "a product that carries the search");
        assert!(!asks_the_page_again("/s?id=5", &page), "the page's path, asking something else");
        assert!(!asks_the_page_again("https://other.example/s?k=lamp", &page), "another host");
        assert!(!asks_the_page_again("/s", &page));
        let nothing = url::Url::parse("https://shop.example/item").unwrap();
        assert!(!asks_the_page_again("/item?id=5", &nothing), "a page asked nothing has nothing to ask again");
        let shop = json!({ "items": [{ "title": "Brass lamp", "url": "/dp/1?keywords=lamp", "price": 3, "sku": "a" }, { "title": "Paper lamp", "url": "/dp/2?keywords=lamp", "price": 4, "sku": "b" }] });
        assert!(defaults_on(&paths(&shop), "search lamps", &["lamp".into()], page.as_str()).iter().any(|f| f == "items[].title"));
    }

    /// A record is named by the name at its top: a title deeper in is a part's (a price box's heading, "Price details" on
    /// every record), even where the part's key comes first.
    #[test]
    fn a_record_is_named_by_its_own_title_not_a_parts() {
        let answer = serde_json::json!({ "results": (0..4).map(|i| serde_json::json!({
            "avgRating": 4.5, "priceBox": { "heading": { "title": "Price details" } }, "title": format!("Flat {i} in Sumida-ku") })).collect::<Vec<_>>() });
        let chosen = defaults(&paths(&answer), "search stays", &["Tokyo".into()]);
        let at = |p: &str| chosen.iter().position(|c| c == p);
        assert!(at("results[].title").is_some_and(|t| at("results[].priceBox.heading.title").is_none_or(|h| t < h)), "{chosen:?}");
    }

    /// A record's name is its name however long it runs: a shop's product names often pass `LONG_TEXT`, and when the
    /// first record's did, `name` read as body text and the seller's name (`sellerName`) came back in its place. The
    /// run that exposed it: a shop search for "usb c cable" on 2026-11-19, whose replies held prices and sellers and no
    /// product names.
    #[test]
    fn a_long_name_is_still_the_records_name_not_another_things() {
        let long = format!("Braided USB C cable 3A fast charging {}", "with nylon jacket and aluminium shell ".repeat(5));
        assert!(long.chars().count() > LONG_TEXT);
        let items: Vec<Value> = (0..6)
            .map(|i| json!({ "name": if i == 0 { long.clone() } else { format!("USB C cable {i}") }, "sellerName": format!("Seller {i}"), "priceShow": format!("${i}.50"), "itemId": format!("{i}") }))
            .collect();
        let answer = json!({ "mods": { "listItems": items }, "mainInfo": { "title": "usb c cable" } });
        let d = defaults(&paths(&answer), "search products with names and prices", &["usb c cable".into()]);
        assert!(d.contains(&"mods.listItems[].name".to_string()), "{d:?}");
        let at = |p: &str| d.iter().position(|c| c == p);
        assert!(at("mods.listItems[].sellerName").is_none_or(|s| at("mods.listItems[].name").is_some_and(|n| n < s)), "the product's name before the seller's: {d:?}");
    }
    /// The other side of a long name: a field long in every record of several is what the records say, not what they
    /// are called. Taken for their name, it filled a reply with a few dozen whole records instead of every record's
    /// short fields (2000 records of an id and a 900-character title kept 35 records, cut).
    #[test]
    fn a_field_long_in_every_record_is_no_name() {
        let items: Vec<Value> = (0..40).map(|i| json!({ "id": i, "title": "x".repeat(900) })).collect();
        let d = defaults(&paths(&json!({ "count": 40, "items": items })), "list the items", &[]);
        assert!(d.contains(&"items[].id".to_string()) && !d.contains(&"items[].title".to_string()), "{d:?}");
        // One record of several with a short title: the field is a name that ran long, and comes back.
        let mut items: Vec<Value> = (0..40).map(|i| json!({ "id": i, "title": "x".repeat(900) })).collect();
        items[3] = json!({ "id": 3, "title": "A short title" });
        let d = defaults(&paths(&json!({ "count": 40, "items": items })), "list the items", &[]);
        assert!(d.contains(&"items[].title".to_string()), "{d:?}");
    }

    use serde_json::json;

    /// A page whose state is a scrap of config (a footer's columns of links) and whose text renders the results is
    /// answered by what it renders: its default fields say back what was searched. A state that holds the results
    /// keeps its own fields.
    #[test]
    fn a_page_whose_state_never_says_the_search_answers_with_what_it_renders() {
        let footer: Vec<Value> = (0..6).map(|i| json!({"textContent": format!("Help {i}"), "href": format!("/help/{i}"), "qa": format!("footer:link-{i}")})).collect();
        let page = json!({
            "title": "Search Results | Films",
            "state": {"company": {"name": "Media Co", "href": "https://media.example/"}, "desktopColumn1": footer},
            "text": format!("Search results for alien\nAlien (1979)\nAliens (1986)\nAlien: Romulus (2024)\n{}", "Help\nAbout\n".repeat(LONG_TEXT)),
            "links": [{"text": "Help", "url": "https://films.example/help"}, {"text": "Alien", "url": "https://films.example/m/alien"}],
        });
        let asked = vec!["alien".to_string()];
        let d = defaults(&paths(&page), "search titles", &asked);
        assert!(!project(&page, &d).to_string().to_lowercase().contains("alien"), "the state defaults miss the search: {d:?}");
        assert_eq!(page_defaults(&page, d, &asked), ["title", "text", "links"]);
        // A state that says the search back keeps its fields.
        let held = json!({
            "title": "alien | Search results",
            "state": {"results": [{"name": "Alien", "year": 1979}, {"name": "Aliens", "year": 1986}]},
            "text": "Search results for alien\nAlien (1979)",
            "links": [],
        });
        let d = defaults(&paths(&held), "search titles", &asked);
        assert_eq!(page_defaults(&held, d.clone(), &asked), d);
        // Nothing asked, or a text that doesn't say it either: the defaults stay.
        let d = defaults(&paths(&page), "search titles", &[]);
        assert_eq!(page_defaults(&page, d.clone(), &[]), d);
    }

    fn markets() -> Value {
        let m = |t: &str, ask: &str, rules: &str| {
            json!({"ticker": t, "title": format!("Fed above {t}?"), "yes_ask_dollars": ask, "no_ask_dollars": "0.99", "volume_fp": "356.00",
                   "rules_primary": rules, "price_ranges": [{"start": "0.00", "end": "1.00", "step": "0.01"}], "result": ""})
        };
        let long = "If the upper bound of the target federal funds rate published on the Federal Reserve's official website is greater than this level following the meeting, then the market resolves to Yes.";
        json!({"cursor": "CgwI", "markets": [m("T6.00", "0.56", long), m("T5.75", "0.61", long), m("T5.50", "0.67", long)]})
    }

    #[test]
    fn every_record_shares_one_path_per_field() {
        let p: Vec<String> = paths(&markets()).into_iter().map(|f| f.path).collect();
        assert!(p.contains(&"markets[].ticker".to_string()));
        assert!(p.contains(&"markets[].price_ranges[].step".to_string()));
        assert_eq!(p.iter().filter(|x| x.as_str() == "markets[].ticker").count(), 1);
        // An object keyed by ids reads every record through {}.
        let keyed = json!({"result": {"XBT": {"c": ["1"], "v": "2"}, "ETH": {"c": ["1"], "v": "2"}, "SOL": {"c": ["1"], "v": "2"},
            "XRP": {"c": ["1"], "v": "2"}, "DOGE": {"c": ["1"], "v": "2"}}});
        let p: Vec<String> = paths(&keyed).into_iter().map(|f| f.path).collect();
        assert_eq!(p, ["result{}.c", "result{}.v"]);
    }

    #[test]
    fn a_call_hands_back_what_its_goal_names_and_each_records_name() {
        let d = defaults(&paths(&markets()), "list open markets for an event series with their yes ask price", &[]);
        assert!(d.contains(&"markets[].yes_ask_dollars".to_string()), "{d:?}");
        assert!(d.contains(&"markets[].ticker".to_string()), "{d:?}");
        // A long text is never handed back unasked.
        assert!(!d.iter().any(|p| p.ends_with("rules_primary")), "{d:?}");
    }

    #[test]
    fn a_price_is_found_by_its_look_when_no_key_names_it() {
        let shop = json!({"results": [{"name": "Hades", "cost": {"formatted": "$24.99"}, "img": "a.png", "id": 1},
            {"name": "Hades II", "cost": {"formatted": "$29.99"}, "img": "b.png", "id": 2}, {"name": "Hades OST", "cost": {"formatted": "$9.99"}, "img": "c.png", "id": 3}]});
        let d = defaults(&paths(&shop), "search the store for a game and get its price", &["hades".into()]);
        assert!(d.contains(&"results[].cost.formatted".to_string()), "{d:?}");
        assert!(d.contains(&"results[].name".to_string()), "{d:?}");
        assert!(!d.contains(&"results[].img".to_string()), "{d:?}");
    }

    #[test]
    fn projection_keeps_the_structure_and_every_record() {
        let kept = project(&markets(), &["markets[].ticker".into(), "markets[].price_ranges[].step".into()]);
        assert_eq!(kept, json!({"markets": [
            {"ticker": "T6.00", "price_ranges": [{"step": "0.01"}]},
            {"ticker": "T5.75", "price_ranges": [{"step": "0.01"}]},
            {"ticker": "T5.50", "price_ranges": [{"step": "0.01"}]}]}));
        // A path naming an object keeps it whole; `*` keeps everything.
        assert_eq!(project(&markets(), &["markets".into()]), json!({"markets": markets()["markets"]}));
        assert_eq!(project(&markets(), &[ALL.into()]), markets());
        // A root list.
        assert_eq!(project(&json!([{"a": 1, "b": 2}, {"a": 3, "b": 4}]), &["[].a".into()]), json!([{"a": 1}, {"a": 3}]));
    }

    #[test]
    fn what_was_left_out_is_listed_and_can_be_added() {
        let big = json!({"markets": (0..40).map(|i| json!({"ticker": format!("T{i}"), "yes_ask_dollars": "0.5", "volume_fp": "1.00",
            "rules_primary": "a long rule that nobody asked for, repeated so that the answer is big enough to trim down for the agent"})).collect::<Vec<_>>()});
        let d = defaults(&paths(&big), "list markets with yes ask price", &[]);
        let (kept, s) = shown(&big, &d, &[]);
        assert!(!s.whole && kept.to_string().len() * 3 < big.to_string().len());
        assert!(s.more.iter().any(|f| f.path == "markets[].volume_fp"));
        let (kept, s) = shown(&big, &d, &["markets[].volume_fp".into()]);
        assert_eq!(kept["markets"][0]["volume_fp"], "1.00");
        assert!(!s.more.iter().any(|f| f.path == "markets[].volume_fp"));
        // A small answer comes back whole.
        let (kept, s) = shown(&json!({"price": "1"}), &d, &[]);
        assert!(s.whole && kept == json!({"price": "1"}));
    }

    #[test]
    fn a_page_for_one_thing_gets_its_own_records() {
        let all = json!({"result": {"data": [{"symbol": "BTC", "name": "Bitcoin", "price": "1"}, {"symbol": "ETH", "name": "Ethereum", "price": "2"},
            {"symbol": "WBTC", "name": "Wrapped Bitcoin", "price": "3"}, {"symbol": "DOGE", "name": "Dogecoin", "price": "4"}]}});
        let got = about(&all, &["bitcoin".into()]);
        // Bitcoin and Wrapped Bitcoin both name it; Ether and Dogecoin don't.
        let names: Vec<&str> = got["result"]["data"].as_array().unwrap().iter().map(|r| r["symbol"].as_str().unwrap()).collect();
        assert_eq!(names, ["BTC", "WBTC"], "{got}");
        assert_eq!(about(&all, &["solana".into()]), all, "none named: left whole");
    }

    /// The parts of a page's search form share a type tag and nothing else: they are one thing's fields, never records,
    /// and the results beside them are the answer's list. Read as records, the form's labels were all a search of
    /// homes handed back ("Adults", "Date"), with not one home.
    #[test]
    fn parts_that_share_only_a_type_tag_are_not_records() {
        let part = |kind: &str, label: &str| serde_json::json!({ "__typename": kind, (label): { "text": { "title": label }, "id": 1 } });
        let answer = serde_json::json!({
            "results": {
                "searchInput": {
                    "stays": part("StaysInput", "dates"), "guests": part("GuestsInput", "adults"), "experiences": part("ExperiencesInput", "when"),
                    "wide": part("WideInput", "where"), "clear": part("ClearParams", "reset"), "trip": part("TripDates", "flexible")
                },
                "searchResults": (0..8).map(|i| serde_json::json!({ "title": format!("Flat in Lisbon {i}"), "subtitle": "Entire home", "rating": "4.9", "id": i })).collect::<Vec<_>>()
            }
        });
        let all = paths(&answer);
        assert!(!all.iter().any(|f| f.path.contains("{}")), "{:?}", all.iter().map(|f| &f.path).collect::<Vec<_>>());
        let d = defaults(&all, "search homes", &["lisbon".into()]);
        assert!(d.iter().any(|p| p == "results.searchResults[].title"), "{d:?}");
        assert!(!d.iter().any(|p| p.contains("searchInput")), "{d:?}");
    }

    /// A page's cache of the answers it was handed (a client's query cache: each entry a `status`, a `requestId`,
    /// timestamps and a `data` that is another answer every time) is not a list of records: its entries share only that
    /// wrapping. The search's own events inside one entry are the answer's records, and a search for events hands back
    /// each event's name, date, venue and link, never the page's menu and footer links that sit in the other entries.
    #[test]
    fn a_cache_of_different_answers_in_one_wrapping_is_not_a_list() {
        let entry = |name: &str, data: serde_json::Value| {
            serde_json::json!({ "status": "fulfilled", "endpointName": name, "requestId": format!("r{name}"), "startedTimeStamp": 1, "fulfilledTimeStamp": 2, "data": data })
        };
        let links = |n: usize, what: &str| (0..n).map(|i| serde_json::json!({ "title": format!("{what} {i}"), "url": format!("https://shop.example/{what}/{i}") })).collect::<Vec<_>>();
        let event = |i: usize| {
            serde_json::json!({ "title": format!("Coldplay tribute night {i}"), "id": format!("ev{i}"), "url": format!("https://tickets.example/event/{i}"),
                "dates": { "startDate": "2027-02-01T00:30:00Z" }, "venue": { "name": format!("Hall {i}"), "city": "Austin" } })
        };
        let answer = serde_json::json!({ "state": { "queries": {
            "featureFlags(undefined)": entry("featureFlags", serde_json::json!({ "checkout": true, "chat": false, "resale": true })),
            "headerConfig(undefined)": entry("headerConfig", serde_json::json!({ "categories": links(6, "category"), "cities": links(9, "city") })),
            "footerConfig(undefined)": entry("footerConfig", serde_json::json!({ "footLinks": links(12, "help"), "social": { "images": links(4, "social") } })),
            "supportConfig(undefined)": entry("supportConfig", serde_json::json!({ "contactUrl": "https://shop.example/contact" })),
            "topSuggestions({\"keyword\":\"coldplay\"})": entry("topSuggestions", serde_json::json!({ "results": links(3, "artist") })),
            "searchEvents({\"keyword\":\"coldplay\"})": entry("searchEvents", serde_json::json!({ "total": 20, "events": (0..20).map(event).collect::<Vec<_>>() })),
        } } });
        let all = paths(&answer);
        assert!(!all.iter().any(|f| f.path.contains("{}")), "{:?}", all.iter().map(|f| &f.path).collect::<Vec<_>>());
        let d = defaults(&all, "search events for an artist with name, date, venue and link", &["coldplay".into()]);
        for want in ["state.queries.searchEvents().data.events[].title", "state.queries.searchEvents().data.events[].venue.name", "state.queries.searchEvents().data.events[].url"] {
            assert!(d.iter().any(|p| p == want), "{want} in {d:?}");
        }
        assert!(d.iter().any(|p| p.starts_with("state.queries.searchEvents().data.events[].dates")), "{d:?}");
        // What sits outside the records fills only the room they leave, after every one of their fields.
        let events = |p: &String| p.starts_with("state.queries.searchEvents().data.events[]");
        let first_other = d.iter().position(|p| !events(p)).unwrap_or(d.len());
        assert!(d[first_other..].iter().all(|p| !events(p)), "the records' fields come first: {d:?}");
    }

    /// An answer whose first parts are big tables of settings (thousands of distinct keys, read before anything else)
    /// still has its records read: its parts share the fields read, and a table can't use them all up first.
    #[test]
    fn big_settings_early_in_an_answer_leave_room_for_its_records() {
        let table = |n: usize, what: &str| (0..n).map(|i| (format!("{what}_{i}"), serde_json::json!(format!("value {i}")))).collect::<serde_json::Map<_, _>>();
        let listing = |i: usize| serde_json::json!({ "id": i, "title": format!("iPhone 15 Pro {i}"), "price": format!("S${}", 900 + i), "url": format!("https://shop.example/p/{i}") });
        let answer = serde_json::json!({
            "Ads": table(3000, "slot"),
            "Translations": table(3000, "label"),
            "SearchListing": { "listingCards": (0..40).map(listing).collect::<Vec<_>>() }
        });
        let all = paths(&answer);
        assert!(all.len() <= MOST_PATHS, "{}", all.len());
        assert!(all.iter().any(|f| f.path == "SearchListing.listingCards[].title"), "the listings were read");
        let d = defaults(&all, "search listings with title, price and link", &["iphone 15".into()]);
        for want in ["SearchListing.listingCards[].title", "SearchListing.listingCards[].price", "SearchListing.listingCards[].url"] {
            assert!(d.iter().any(|p| p == want), "{want} in {d:?}");
        }
    }

    /// A search's answer whose page state also holds a bigger list (a catalog of every category, keyed by id) answers
    /// with the records that say the search back, however deep in their parts the words sit; and a record's own link
    /// and date, not each of its parts' pictures and times, come back for a goal that asks for a link and a date.
    #[test]
    fn a_search_answers_with_the_records_that_say_it_back_not_the_biggest_list() {
        let category = |i: usize| serde_json::json!({ "name": format!("Category {i}"), "slug": format!("cat-{i}"), "image_url": format!("https://shop.example/c/{i}.png"), "count": i });
        let card = |i: usize, title: &str| serde_json::json!({ "productCard": { "id": format!("P{i}"), "price": format!("S${}", 400 + i), "deepLink": format!("https://shop.example/p/{i}"),
            "listedAt": "2026-11-01T10:00:00Z", "infoFields": [{ "fields": [{ "paragraph": { "text": title } }] }],
            "photos": [{ "url": format!("https://shop.example/img/{i}a.jpg"), "takenAt": "2026-10-01T10:00:00Z" }, { "url": format!("https://shop.example/img/{i}b.jpg"), "takenAt": "2026-10-02T10:00:00Z" }] } });
        let titles = ["iPhone 15", "iPhone 15 Pro", "iPhone 15 Plus", "iPhone 15 Pro Max", "iPhone 16", "iPhone 14"];
        let answer = serde_json::json!({
            "Collection": { "collections": (0..60).map(|i| (format!("{i}"), category(i))).collect::<serde_json::Map<_, _>>() },
            "Search": { "results": titles.iter().enumerate().map(|(i, t)| card(i, t)).collect::<Vec<_>>() }
        });
        let d = defaults(&paths(&answer), "search listings with title, price, date and link", &["iphone 15".into()]);
        let results = |p: &String| p.starts_with("Search.results[]");
        assert!(d.first().is_some_and(results), "the results come first: {d:?}");
        for want in ["Search.results[].productCard.price", "Search.results[].productCard.deepLink", "Search.results[].productCard.listedAt"] {
            assert!(d.iter().any(|p| p == want), "{want} in {d:?}");
        }
        assert!(!d.iter().any(|p| p.contains("photos[]")), "a record's link and date, not its photos': {d:?}");
    }

    /// Defaults chosen on one word's answer (its cards) are gone from another word's answer that lists its results
    /// elsewhere (listings), however much of the page around them both answers share.
    #[test]
    fn defaults_whose_records_are_gone_from_an_answer_say_so() {
        let page = |cards: serde_json::Value, listings: serde_json::Value| serde_json::json!({ "Ads": [{ "unit": "a" }, { "unit": "b" }, { "unit": "c" }], "Products": { "results": cards }, "Listings": { "cards": listings } });
        let cards = serde_json::json!([{ "title": "iPhone 15", "price": "S$488" }, { "title": "iPhone 15 Pro", "price": "S$618" }]);
        let listings = serde_json::json!([{ "title": "IKEA chair", "price": "S$20" }, { "title": "IKEA stool", "price": "S$9" }]);
        let chosen = defaults(&paths(&page(cards.clone(), serde_json::json!(null))), "search listings with title and price", &["iphone 15".into()]);
        assert!(chosen.first().is_some_and(|p| p.starts_with("Products.results[]")), "{chosen:?}");
        assert!(!records_gone(&chosen, &paths(&page(cards, serde_json::json!(null)))), "the same word's answer holds them");
        assert!(records_gone(&chosen, &paths(&page(serde_json::json!(null), listings.clone()))), "another word's answer lists elsewhere");
        let again = defaults(&paths(&page(serde_json::json!(null), listings)), "search listings with title and price", &["ikea".into()]);
        assert!(again.first().is_some_and(|p| p.starts_with("Listings.cards[]")), "chosen again on that answer: {again:?}");
    }

    /// Defaults chosen for one element variant inside a polymorphic array (`listingCard.*`) are gone when another
    /// query populates the exact same outer array with a different variant (`productCard.*`), even when ambient page
    /// keys still satisfy the goal words (`title`, `price`).
    #[test]
    fn defaults_for_polymorphic_list_items_are_gone_when_element_shape_changes() {
        let wrap = |rows: serde_json::Value| {
            serde_json::json!({
                "Search": {
                    "results": rows,
                    "ui": { "tab": { "title": "Certified" } }
                },
                "Sell": { "priceSuggestionContextId": 0 },
                "Collection": { "items": { "1": { "meta_title": "Watches", "name": "Watches" } } }
            })
        };
        let listing_rows = serde_json::json!([
            { "listingCard": { "title": "Diver Watch 1", "price": "S$19,850", "badge": "Verified" } },
            { "listingCard": { "title": "Diver Watch 2", "price": "S$21,200" } }
        ]);
        let listing_no_badge = serde_json::json!([
            { "listingCard": { "title": "Diver Watch 3", "price": "S$18,500" } },
            { "listingCard": { "title": "Diver Watch 4", "price": "S$20,100" } }
        ]);
        let product_rows = serde_json::json!([
            { "productCard": { "name": "Tablet Mini 6", "price": "358.00" } },
            { "productCard": { "name": "Tablet Mini 7", "price": "620.00" } }
        ]);
        let null_listing_rows = serde_json::json!([
            { "listingCard": { "title": null, "price": null }, "productCard": { "name": "Tablet Mini 6", "price": "358.00" } }
        ]);

        let page_a = wrap(listing_rows);
        let page_a_partial = wrap(listing_no_badge);
        let page_b = wrap(product_rows);
        let page_null = wrap(null_listing_rows);

        let chosen = defaults(&paths(&page_a), "search listings with title and price", &["diver watch".into()]);
        assert!(chosen.first().is_some_and(|p| p.starts_with("Search.results[].listingCard.")), "{chosen:?}");
        assert!(!records_gone(&chosen, &paths(&page_a)), "same variant keeps defaults");
        assert!(!records_gone(&chosen, &paths(&page_a_partial)), "dropping one optional sub-field keeps defaults");
        assert!(records_gone(&chosen, &paths(&page_b)), "polymorphic element variant change must mark defaults stale");
        assert!(records_gone(&chosen, &paths(&page_null)), "all-null chosen variant leaves must mark defaults stale");

        // Whole-list selection stays valid across variants.
        let whole_list = vec!["Search.results[]".to_string()];
        assert!(!records_gone(&whole_list, &paths(&page_b)), "whole-list path stays valid on new variant");

        // Recomputing defaults on query B selects productCard fields instead of projecting [null, null].
        let stale_proj = project(&page_b, &chosen);
        assert_eq!(stale_proj["Search"]["results"], serde_json::json!([null, null]));
        let fresh = defaults(&paths(&page_b), "search listings with title and price", &["tablet mini".into()]);
        assert!(fresh.iter().any(|p| p.starts_with("Search.results[].productCard.")), "{fresh:?}");
    }

    /// Records keyed by their ids, alike in what they hold, are still read as one list, a field or two missing from some.
    #[test]
    fn records_keyed_by_id_alike_in_what_they_hold_are_a_list() {
        let quote = |p: &str, extra: bool| {
            let mut q = serde_json::json!({ "price": { "last": p, "open": "1" }, "volume": "9", "name": "coin" });
            if extra {
                q["note"] = serde_json::json!("halted");
            }
            q
        };
        let answer = serde_json::json!({ "result": { "XBT": quote("1", false), "ETH": quote("2", true), "SOL": quote("3", false), "XRP": quote("4", false), "ADA": quote("5", true) } });
        let p: Vec<String> = paths(&answer).into_iter().map(|f| f.path).collect();
        assert!(p.contains(&"result{}.price.last".to_string()), "{p:?}");
        assert!(p.contains(&"result{}.note".to_string()), "{p:?}");
    }

    /// A list under a field keyed by what it was asked with (`searchEvents({"keyword":"x"})`, written `searchEvents()`)
    /// is there in the next answer, whose key holds that answer's own arguments: the answer is no frame without records.
    #[test]
    fn a_list_under_a_field_keyed_by_its_arguments_is_there_in_the_next_answer() {
        let answer = |word: &str, events: serde_json::Value| serde_json::json!({ "queries": { (format!("searchEvents({{\"keyword\":\"{word}\"}})")): { "data": { "events": events } } } });
        let fields: Vec<String> = paths(&answer("first", serde_json::json!([{ "title": "a" }, { "title": "b" }]))).into_iter().map(|f| f.path).collect();
        assert!(fields.iter().any(|f| f == "queries.searchEvents().data.events[].title"), "{fields:?}");
        assert!(!frame_without_records(&answer("next", serde_json::json!([{ "title": "c" }])), &fields), "another word's answer holds its list");
        assert!(!frame_without_records(&answer("none", serde_json::json!([])), &fields), "an empty list is there");
        assert!(frame_without_records(&serde_json::json!({ "queries": { "searchEvents({\"keyword\":\"x\"})": { "status": "pending" } } }), &fields), "no list at all");
    }

    /// A field keyed by what it was asked with is one field: its path leaves the arguments out, and the same path
    /// reads the next answer, whose key holds another request's arguments.
    #[test]
    fn a_key_that_carries_its_arguments_names_one_field() {
        let state = |request: &str, city: &str| {
            let mut search = Map::new();
            search.insert(format!("search({{\"input\":{{\"requestId\":\"{request}\",\"location\":{{\"name\":\"{city}\"}}}}}})"), serde_json::json!({
                "results": (0..6).map(|i| serde_json::json!({ "name": format!("Hotel {city} {i}"), "price": format!("S$ {}", 100 + i) })).collect::<Vec<_>>()
            }));
            serde_json::json!({ "ROOT_QUERY": { "searchQueries": Value::Object(search) } })
        };
        let first = state("32f73a0b5eb00a55", "Paris");
        let chosen = defaults(&paths(&first), "search stays", &["paris".into()]);
        assert!(chosen.iter().any(|p| p == "ROOT_QUERY.searchQueries.search().results[].name"), "{chosen:?}");
        assert!(!chosen.iter().any(|p| p.contains("32f73a0b5eb00a55")), "no request's id in a path: {chosen:?}");
        let later = project(&state("9c1d4e77aa015b02", "Osaka"), &chosen);
        assert!(later.to_string().contains("Hotel Osaka 3"), "{later}");
    }

    /// A record is the outermost thing that repeats, and what its parts hold is the record's: a flight whose fields
    /// mostly sit in its legs and its fares is still the record, and comes back with a fare a number under a key that
    /// names a price says, as an API hands one over with no currency sign.
    #[test]
    fn a_list_inside_a_record_is_a_part_of_it() {
        let flight = |i: usize| serde_json::json!({
            "id": format!("it-{i}"),
            "legs": [{ "flightNo": format!("CX{}", 500 + i), "depart": "2027-06-01 02:35:00", "arrive": "2027-06-01 06:30:00", "from": "PEK", "to": "HKG", "aircraft": "A350", "meal": "yes", "cabin": "Y" },
                     { "flightNo": format!("CX{}", 700 + i), "depart": "2027-06-01 08:00:00", "arrive": "2027-06-01 12:00:00", "from": "HKG", "to": "SIN", "aircraft": "A330", "meal": "yes", "cabin": "Y" }],
            "policies": [{ "policyId": format!("p-{i}"), "price": { "totalPrice": 196 + i, "tax": 98.9 } }]
        });
        let answer = serde_json::json!([{ "head": { "transactionID": "t1" }, "cityList": [{ "name": "Beijing", "cityId": 1 }, { "name": "Singapore", "cityId": 73 }], "itineraryList": (0..12).map(flight).collect::<Vec<_>>() }]);
        let d = defaults(&paths(&answer), "search flights from a city", &["bjs".into()]);
        assert!(d.iter().any(|p| p == "[].itineraryList[].policies[].price.totalPrice"), "the fare: {d:?}");
        assert!(d.iter().any(|p| p.starts_with("[].itineraryList[].legs[]")), "what the flight is: {d:?}");
    }

    /// What repeats most is what the answer lists: a page laid out as a few zones, one of which holds the twenty
    /// products, answers with the products, not with its zones.
    #[test]
    fn the_list_that_repeats_most_is_the_answers() {
        let item = |i: usize| serde_json::json!({ "title": format!("Towel set {i}"), "brand": "Casaluna", "summary": { "price": { "current": format!("${}.00", 10 + i) }, "rating": 4.5, "reviews": 120 + i } });
        let zone = |name: &str, items: Vec<Value>| serde_json::json!({ "zone_id": name, "layout": "grid", "theme": "light", "modules": [{ "slot": "main", "kind": "list", "items": items }] });
        let answer = serde_json::json!({ "zones": [zone("header", vec![]), zone("results", (0..20).map(item).collect()), zone("footer", vec![])] });
        let d = defaults(&paths(&answer), "search products", &["towels".into()]);
        assert!(d.iter().any(|p| p == "zones[].modules[].items[].title"), "{d:?}");
        assert!(d.first().is_some_and(|p| p.starts_with("zones[].modules[].items[]")), "the products lead: {d:?}");
    }

    #[test]
    fn a_wrapped_record_keeps_its_requested_text_and_handle() {
        let rows: Vec<Value> = (0..8).map(|i| serde_json::json!({
            "entryId": format!("post-{i}"),
            "content": { "item": { "result": {
                "legacy": { "display_text_range": [0, 200], "full_text": format!("Post {i}: {}", "a line of text. ".repeat(24)) },
                "core": { "user": { "result": { "profile": { "screen_name": format!("reader{i}") } } } }
            } } }
        })).collect();
        let answer = serde_json::json!({"data": {"saved": {"timeline": {"instructions": [{"add": {"entries": rows}}]}}}});
        let d = defaults(&paths(&answer), "my saved posts: each post's text and author handle", &[]);
        assert!(d.iter().any(|p| p.ends_with(".full_text")), "{d:?}");
        assert!(d.iter().any(|p| p.ends_with(".screen_name")), "{d:?}");
        assert!(!d.iter().any(|p| p.ends_with(".display_text_range")), "{d:?}");
    }

    /// A record with a price comes back with it, whatever the goal's words: its own price, the shallowest, once.
    #[test]
    fn a_record_that_carries_a_price_says_it_beside_its_name() {
        let answer = serde_json::json!({ "results": (0..8).map(|i| serde_json::json!({
            "title": format!("Flat in Lisbon {i}"), "rating": "4.9", "id": i,
            "displayPrice": { "primaryLine": { "price": format!("${} SGD", 900 + i), "label": "for 5 nights" }, "details": [{ "priceString": "$1,485.71 SGD" }] }
        })).collect::<Vec<_>>() });
        let d = defaults(&paths(&answer), "search homes", &["lisbon".into()]);
        assert!(d.iter().any(|p| p == "results[].title"), "{d:?}");
        assert!(d.iter().any(|p| p == "results[].displayPrice.primaryLine.price"), "{d:?}");
        assert!(!d.iter().any(|p| p.ends_with("priceString")), "one price, the record's own: {d:?}");
    }

    /// A list that holds one record wraps the answer: the records are the list inside it, however many more fields the
    /// wrapping has. A page's state handed over as one element of a list made every field of the page a "record's", and
    /// a search whose results never say the search back handed back the page's labels and none of the results.
    #[test]
    fn a_list_of_one_wraps_the_answer_and_is_not_its_records() {
        let chrome: serde_json::Map<String, serde_json::Value> = (0..40).map(|i| (format!("label{i}"), serde_json::json!(format!("Label {i}")))).collect();
        let answer = serde_json::json!({
            "clientData": [[null, { "data": { "page": chrome, "results": (0..8).map(|i| serde_json::json!({ "title": format!("Flat by the river {i}"), "subtitle": "Entire home", "rating": "4.9", "id": i })).collect::<Vec<_>>() } }]]
        });
        let d = defaults(&paths(&answer), "search homes", &["bangkok".into()]);
        assert!(d.iter().any(|p| p == "clientData[][].data.results[].title"), "{d:?}");
    }

    /// A search's answer whose results have no field the goal names, beside as many counts at its top, hands back the
    /// results, not the counts. The answer that exposed it: a news search's `result[]` (headline, url, body …) next
    /// to a `meta` of eight numbers, answered with the numbers alone.
    #[test]
    fn a_list_of_records_beats_counts_as_rich_as_it() {
        let answer = serde_json::json!({
            "message": "success",
            "meta": { "start": 1, "end": 10, "of": 1959, "total": 10, "maxScore": 0, "duration": 0, "excludedContent": 0 },
            "result": (0..10).map(|i| serde_json::json!({ "path": format!("https://news.example/{i}"), "type": "NewsArticle", "headline": format!("Story {i} on the weather"), "thumbnail": format!("https://img.example/{i}.jpg"), "stellarID": format!("id{i}"), "url": format!("https://news.example/{i}"), "lastModifiedDate": "2026-11-03T15:52:49.829Z", "body": "A long body of text ".repeat(20) })).collect::<Vec<_>>(),
        });
        let d = defaults(&paths(&answer), "search the site's news stories", &["climate".into()]);
        assert!(d.iter().any(|p| p.starts_with("result[]")), "{d:?}");
        assert!(!d.iter().any(|p| p.starts_with("meta.")), "{d:?}");
    }

    /// Defaults chosen before the rule told a search's results from its counts (`meta.*`) are chosen again: they miss
    /// the answer's records. Defaults that hold a list's fields, or an answer with no list, stand.
    #[test]
    fn defaults_that_miss_the_records_are_chosen_again() {
        let answer = serde_json::json!({ "meta": { "of": 1959, "total": 10 }, "result": [{ "headline": "a", "url": "https://n.example/a" }, { "headline": "b", "url": "https://n.example/b" }] });
        let all = paths(&answer);
        assert!(misses_the_records(&["meta.of".into(), "meta.total".into()], &all));
        assert!(!misses_the_records(&["result[].headline".into()], &all));
        assert!(!misses_the_records(&[], &all));
        let one = paths(&serde_json::json!({ "price": 3, "name": "coin" }));
        assert!(!misses_the_records(&["price".into()], &one));
    }

    /// A record's name written as text (`titleText`) is its title: a film search's results are named by it, not by
    /// their ids.
    #[test]
    fn a_name_written_as_text_names_the_record() {
        let answer = serde_json::json!({ "results": [{ "index": "tt1375666", "listItem": { "titleId": "tt1375666", "originalTitleText": "Inception", "titleText": "Inception", "titleType": { "id": "movie" } } }, { "index": "tt0816692", "listItem": { "titleId": "tt0816692", "originalTitleText": "Interstellar", "titleText": "Interstellar", "titleType": { "id": "movie" } } }] });
        let d = defaults(&paths(&answer), "search IMDb titles", &["space station drama".into()]);
        assert!(d.iter().any(|p| p.ends_with("TitleText") || p.ends_with("titleText")), "{d:?}");
        assert_eq!(names_as("titleText").as_deref(), Some("title"));
        assert_eq!(names_as("name").as_deref(), Some("name"));
        assert_eq!(names_as("text").as_deref(), Some("text"));
    }

    /// An archive's search: a report of the request and the session at the top, the hits far below. The defaults are
    /// the hits and their names; what the request said back stays out.
    #[test]
    fn an_answer_with_records_answers_with_them_not_the_request_said_back() {
        let answer = json!({
            "session": {"client": {"archive_user": false, "tier": "free"}},
            "request": {"search": {"user_query": "apollo 11", "client_url": "https://archive.example/search?query=apollo%2011", "hits_per_page": 50, "items": 3}},
            "response": {"body": {"hits": {"total": 2, "hits": [
                {"fields": {"title": "Apollo 11 launch", "mediatype": "movies", "downloads": 10, "date": "1969-07-16"}},
                {"fields": {"title": "Apollo 11 landing", "mediatype": "audio", "downloads": 20, "date": "1969-07-20"}}]}}},
        });
        let d = defaults(&paths(&answer), "search archive items", &["apollo 11".into()]);
        assert!(d.contains(&"response.body.hits.hits[].fields.title".to_string()), "{d:?}");
        assert!(!d.iter().any(|p| p == "request.search.user_query"), "the request said back: {d:?}");
        let last = d.iter().rposition(|p| p.starts_with("response.")).unwrap();
        assert!(d[..=last].iter().all(|p| p.starts_with("response.")), "the records come first: {d:?}");
    }

    /// What a reply leaves out leads to the answer's records, however much it says about the request before them.
    #[test]
    fn what_was_left_out_shows_the_records_first() {
        let report: serde_json::Map<String, Value> = (0..40).map(|i| (format!("setting_{i}"), json!(format!("value of setting {i} that nobody asked for")))).collect();
        let answer = json!({ "report": report, "padding": "x".repeat(4000), "stats": {"took": 3},
            "body": {"hits": [{"title": "One", "creator": "A", "year": 1969, "extra": {"a": 1, "b": 2}}, {"title": "Two", "creator": "B", "year": 1970, "extra": {"a": 1, "b": 2}}]} });
        let (_, s) = shown(&answer, &["stats.took".to_string()], &[]);
        assert!(s.more.iter().take(5).any(|f| f.path == "body.hits[].title"), "{:?}", s.more.iter().take(6).map(|f| &f.path).collect::<Vec<_>>());
    }

    /// A site's log of the request can name the machine that asked. It is never a default, nor shown as an example, and
    /// is hidden wherever else it comes back; a caller who asks for that field, or a goal that names it, gets it.
    #[test]
    fn a_callers_network_address_comes_back_only_when_asked_for() {
        let answer = json!({"session": {"client_id": "8.8.4.4:sra:cip", "note": "from 2001:4860:4860::8888 today"}, "version": "10.0.0.1", "at": "127.0.0.1",
            "hits": [{"title": "One", "year": 1969, "pages": 3}, {"title": "Two", "year": 1970, "pages": 4}]});
        let all = paths(&answer);
        assert_eq!(all.iter().find(|f| f.path == "session.client_id").map(|f| (f.kind, f.example.clone())), Some(("address", None)));
        assert!(!defaults(&all, "search items", &[]).contains(&"session.client_id".to_string()));
        let hidden = without_addresses(answer.clone(), "search items", &[]);
        assert_eq!(hidden["session"]["client_id"], "[address]:sra:cip");
        assert_eq!(hidden["session"]["note"], "from [address] today");
        assert_eq!((hidden["version"].clone(), hidden["at"].clone()), (json!("10.0.0.1"), json!("127.0.0.1")), "a private or local address says nothing");
        assert_eq!(without_addresses(answer.clone(), "search items", &["session.client_id".into()])["session"]["client_id"], "8.8.4.4:sra:cip");
        assert_eq!(without_addresses(answer.clone(), "search items", &["session".into()])["session"]["client_id"], "8.8.4.4:sra:cip");
        assert_eq!(without_addresses(answer.clone(), "search items", &[ALL.into()]), answer);
        assert_eq!(without_addresses(json!({"ip": "8.8.4.4"}), "get my ip address", &[]), json!({"ip": "8.8.4.4"}));
        assert_eq!(without_addresses(json!({"v": "1.2.3", "n": "12.5", "t": "2026.11.06"}), "x", &[]), json!({"v": "1.2.3", "n": "12.5", "t": "2026.11.06"}));
    }

    #[test]
    fn names_are_read_by_their_words() {
        assert_eq!(name_words("last_price_dollars"), ["last", "price", "dollars"]);
        assert_eq!(name_words("yesAskDollars"), ["yes", "ask", "dollars"]);
        assert!(names("data.coinInfo.price", "prices"));
        assert!(names("results[].full_price.amount", "price"));
        assert!(!names("markets[].close_time", "markets"), "a list's name is not its records' field");
        assert!(!names("data.pageProps.budget", "get"));
    }
    /// The walk that exposed it: a stays search read from the page's own state. After a few plain asks the site
    /// served the page without that state, the request's key and nothing beneath it, and the call handed the frame
    /// back as an answer. Its records' list is not there at all; a search that found nothing has its list, empty.
    #[test]
    fn a_frame_with_none_of_the_routes_records_is_told_from_a_search_that_found_nothing() {
        let fields = vec!["client[][].data.search.results[].title".to_string(), "client[][].data.search.results[].price".to_string()];
        let answered: Value = serde_json::from_str(r#"{"client":[["key",{"data":{"search":{"results":[{"title":"Flat","price":"$9"}]}}}]]}"#).unwrap();
        let nothing_found: Value = serde_json::from_str(r#"{"client":[["key",{"data":{"search":{"results":[]}}}]]}"#).unwrap();
        let frame: Value = serde_json::from_str(r#"{"client":[["key"]]}"#).unwrap();
        assert!(!frame_without_records(&answered, &fields));
        assert!(!frame_without_records(&nothing_found, &fields), "the list is there, empty");
        assert!(frame_without_records(&frame, &fields));
        assert!(!frame_without_records(&frame, &["title".to_string(), "text".to_string()]), "no field under a list says nothing");
        assert!(!frame_without_records(&serde_json::json!({ "results": [] }), &["results[].title".to_string()]));
        assert!(frame_without_records(&serde_json::json!({ "error": "x" }), &["results[].title".to_string()]));
    }

    /// The walk that exposed it: a marketplace whose search call answers with its listings drawn already, markup in
    /// one field, beside flags and ranking notes. The default answer was the notes; the fifty-nine listings were in
    /// a long text nobody was shown. Markup a field carries is read as a page is: its text and its links.
    #[test]
    fn markup_carried_in_a_field_is_read_as_a_page() {
        let base: url::Url = "https://www.market.example/search?q=scarf".parse().unwrap();
        let cards: String = (0..20).map(|i| format!(r#"<li class="card"><a href="/listing/{i}/wool-scarf-number-{i}"><h3>Wool scarf number {i}, hand knitted in the hills</h3></a><span>${i}.00</span></li>"#)).collect();
        let answer = serde_json::json!({ "jsData": { "organic_count": 20 }, "output": { "results": format!("<ul>{cards}</ul>") }, "label": "<b>New</b>" });
        let read = with_markup_read(answer, &base);
        let links = read["output"]["results"]["links"].as_array().expect("the markup's links");
        assert_eq!(links.len(), 20);
        assert_eq!(links[0]["url"], "https://www.market.example/listing/0/wool-scarf-number-0");
        assert!(read["output"]["results"]["text"].as_str().is_some_and(|t| t.contains("Wool scarf number 7")));
        assert_eq!(with_markup_read_at(serde_json::json!({ "output": { "results": format!("<ul>{cards}</ul>") } }), &base).1, vec!["output.results".to_string()]);
        assert_eq!(read["label"], "<b>New</b>", "a formatted label is a value");
        assert_eq!(read["jsData"]["organic_count"], 20);
        let prose = format!("<p>{}</p>", "a long note with no link in it. ".repeat(100));
        assert_eq!(with_markup_read(Value::String(prose.clone()), &base), Value::String(prose), "markup that links nowhere stays text");
    }

    /// A search's hits, each echoed field by field with the words it matched marked (`_marked`), beside the hit's own
    /// fields, a page number and a cursor for the next page. Invented, from the shape of a search API's answer.
    fn marked_hits() -> Value {
        let hit = |n: u32| {
            json!({ "title": format!("Rust story number {n}"), "url": format!("https://news.example/{n}-rust"), "story_id": 1000 + n, "object_id": format!("{}", 1000 + n), "author": format!("writer{n}"),
                    "_marked": { "title": { "value": format!("<em>Rust</em> story number {n}"), "level": "full", "words": ["rust"] },
                                 "url": { "value": format!("https://news.example/{n}-<em>rust</em>"), "level": "full", "words": ["rust"] },
                                 "author": { "value": format!("writer{n}"), "level": "none", "words": [] } } })
        };
        json!({ "hits": (0..30).map(hit).collect::<Vec<_>>(), "page": 0, "cursor": "next-page-token" })
    }

    #[test]
    fn a_highlight_copy_of_a_field_is_left_out_by_default() {
        let answer = marked_hits();
        let all = paths(&answer);
        assert_eq!(copies(&all), [MarkedCopy { part: "hits[]._marked".into(), of: "hits[].title".into(), echo: true }]);
        // The copies say the search back, as the hit's own title does: the rule keeps the title and leaves the copy.
        let d = defaults(&all, "search stories", &["rust".into()]);
        assert!(d.contains(&"hits[].title".to_string()), "{d:?}");
        assert!(!d.iter().any(|p| p.starts_with("hits[]._marked")), "{d:?}");
        // Defaults chosen before (or named by a proposer) that hold the copy: the field it copies comes back instead,
        // and the reply names the part it left out rather than listing its fields.
        let named: Vec<String> = ["hits[]._marked.title.value", "hits[]._marked.url.words", "hits[].story_id", "cursor"].map(String::from).to_vec();
        let (kept, s) = shown_for(&answer, &named, &[], "search stories");
        assert_eq!(s.returned, ["hits[].title", "hits[].url", "hits[].story_id", "cursor"]);
        assert_eq!(kept["hits"][0], json!({ "title": "Rust story number 0", "url": "https://news.example/0-rust", "story_id": 1000 }));
        assert_eq!(kept["cursor"], "next-page-token", "a paging cursor named is kept");
        assert_eq!(s.copies, ["hits[]._marked"]);
        assert!(!s.more.iter().any(|f| f.path.starts_with("hits[]._marked")), "{:?}", s.more);
        assert!(s.more.iter().any(|f| f.path == "hits[].object_id"), "an id said twice is no copy: {:?}", s.more);
        assert!(kept.to_string().len() * 2 < answer.to_string().len());
    }

    #[test]
    fn a_field_the_goal_names_is_always_kept() {
        let answer = marked_hits();
        let goal = "search stories with their marked titles";
        let d = defaults(&paths(&answer), goal, &["rust".into()]);
        assert!(d.iter().any(|p| p.starts_with("hits[]._marked.title")), "{d:?}");
        let (kept, s) = shown_for(&answer, &d, &[], goal);
        assert_eq!(kept["hits"][0]["_marked"]["title"]["value"], "<em>Rust</em> story number 0");
        assert!(s.copies.is_empty(), "{:?}", s.copies);
        // A goal that names the field it copies asks for the field, not the copy.
        let (kept, s) = shown_for(&answer, &["hits[]._marked.title.value".to_string()], &[], "search stories with their titles");
        assert_eq!(kept["hits"][0], json!({ "title": "Rust story number 0" }));
        assert_eq!(s.copies, ["hits[]._marked"]);
    }

    #[test]
    fn all_fields_come_back_when_asked() {
        let answer = marked_hits();
        let d = vec!["hits[].title".to_string()];
        let (kept, s) = shown_for(&answer, &d, &[ALL.into()], "search stories");
        assert!(s.whole && kept == answer && s.copies.is_empty());
        // A copy asked for by its path comes back, and is no longer said to be left out.
        let (kept, s) = shown_for(&answer, &d, &["hits[]._marked".into()], "search stories");
        assert_eq!(kept["hits"][3]["_marked"]["url"]["value"], "https://news.example/3-<em>rust</em>");
        assert!(s.copies.is_empty(), "{:?}", s.copies);
        assert!(serde_json::to_value(&s).unwrap().get("copies").is_none(), "nothing left out, nothing said");
        // A copy an agent judged to be the answer (run.rs passes judged fields as asked for) comes back as judged.
        let judged = vec!["hits[]._marked.title.value".to_string()];
        let (kept, _) = shown_for(&answer, &judged, &judged, "search stories");
        assert_eq!(kept["hits"][0], json!({ "_marked": { "title": { "value": "<em>Rust</em> story number 0" } } }));
    }

    /// Only the copy goes: a part that holds a copy of the record's title beside a field of its own keeps that field.
    #[test]
    fn only_the_copy_is_left_out_not_the_part_around_it() {
        let item = |n: u32| json!({ "title": format!("Desk lamp {n}"), "seo": { "title": { "value": format!("<b>Desk lamp {n}</b>") }, "blurb": format!("A lamp for reading, model {n}") } });
        let answer = json!({ "items": (0..5).map(item).collect::<Vec<_>>() });
        assert_eq!(copies(&paths(&answer)), [MarkedCopy { part: "items[].seo.title".into(), of: "items[].title".into(), echo: false }]);
        // A formatted label with no plain twin is a value, and a value said twice with no markup is no copy.
        assert!(copies(&paths(&json!({ "items": [{ "label": "<b>New</b>", "id": "7", "key": "7" }, { "label": "<b>Old</b>", "id": "8", "key": "8" }] }))).is_empty());
        assert_eq!(unmarked("go <em>rust</em> & a < b"), "go rust & a < b");
    }

    /// Regression for Steve's RC2 Windows report (4 Dec 2026, UNB-377): a repository route asked for "stars"
    /// kept boolean `star.viewerHasStarred` / `star.canStar` and dropped the numeric `stargazerCount` because
    /// `same_word` did not match `stargazer` to `star`.
    #[test]
    fn github_stars_goal_keeps_stargazer_count_on_different_repo() {
        let answer = json!({
            "payload": {
                "codeViewRepoRoute": {
                    "overview": {
                        "sidebarAboutData": {
                            "repoName": "serde",
                            "description": "Serialization framework for Rust",
                            "stargazerCount": 11108,
                            "forksCount": 900,
                            "star": { "viewerHasStarred": false, "canStar": false }
                        }
                    }
                }
            }
        });
        let d = defaults_on(
            &paths(&answer),
            "get repository stars",
            &["serde-rs".into(), "serde".into()],
            "https://code.example/tokio-rs/tokio",
        );
        assert!(
            d.iter().any(|p| p.ends_with("stargazerCount")),
            "stargazerCount must be included in defaults for a stars goal: {d:?}"
        );
    }

    /// Regression for Steve's RC2 Windows report (4 Dec 2026, UNB-378): news pages with embedded site navigation
    /// trees (`mainNavigation`, `hamburgerNavigation`, `subMenus`, `footer`) returned the site menu instead of the
    /// actual news headlines.
    #[test]
    fn bbc_news_returns_headlines_instead_of_navigation_menu() {
        let sub_menu = |slug: &str, title: &str| {
            json!({
                "id": format!("nav-{slug}"),
                "title": title,
                "slug": slug,
                "path": format!("/news/{slug}"),
                "subMenus": [
                    { "id": format!("sub-{slug}-a"), "title": format!("{title} Top"), "slug": format!("{slug}-top"), "path": format!("/news/{slug}/top") },
                    { "id": format!("sub-{slug}-b"), "title": format!("{title} Latest"), "slug": format!("{slug}-latest"), "path": format!("/news/{slug}/latest") }
                ]
            })
        };
        let bbc_like = json!({
            "props": {
                "pageProps": {
                    "slug": ["news"],
                    "pageKey": "@\"news\",",
                    "navigation": {
                        "mainNavigation": [
                            { "id": "nav-home", "title": "Home", "slug": "home", "path": "/home", "subMenus": [] },
                            { "id": "nav-news", "title": "News", "slug": "news", "path": "/news", "subMenus": [sub_menu("world", "World"), sub_menu("uk", "UK"), sub_menu("business", "Business")] },
                            { "id": "nav-sport", "title": "Sport", "slug": "sport", "path": "/sport", "subMenus": [sub_menu("football", "Football")] }
                        ],
                        "hamburgerNavigation": [
                            { "id": "ham-news", "title": "News", "slug": "news", "path": "/news", "subMenus": [sub_menu("science", "Science"), sub_menu("tech", "Tech")] }
                        ],
                        "footer": {
                            "contentLinks": [
                                { "title": "News", "path": "/news" },
                                { "title": "Sport", "path": "/sport" },
                                { "title": "Weather", "path": "/weather" }
                            ]
                        }
                    },
                    "page": {
                        "@\"news\",": {
                            "id": "urn:bbc:tipo:topic:news",
                            "slug": "news",
                            "seo": {
                                "title": "News - Breaking news and top stories",
                                "openGraph": { "title": "News - Breaking news and top stories" }
                            },
                            "sections": [
                                {
                                    "type": "collection",
                                    "title": "Top Stories",
                                    "content": (0..6).map(|i| json!({
                                        "title": format!("Breaking headline number {i} from international summit"),
                                        "href": format!("/news/articles/story-{i}"),
                                        "description": format!("Summary of breaking story number {i}"),
                                        "metadata": { "type": "article", "subtype": "news" }
                                    })).collect::<Vec<_>>()
                                }
                            ]
                        }
                    }
                }
            }
        });
        let all = paths(&bbc_like);
        let d = defaults_on(&all, "get top news headlines", &["news".into()], "https://news.example/news");
        assert!(
            d.iter().any(|p| p.contains("sections[].content[].title")),
            "news headlines must come from sections[].content[].title, not site navigation: {d:?}"
        );
        assert!(
            d.iter().all(|p| !p.contains("navigation.") && !p.contains("footer.")),
            "site navigation and footer links must not crowd out headlines: {d:?}"
        );

        // Second general news layout: headerNav + breadcrumbs + footerMenus beside articles[].
        let general_news = json!({
            "headerNav": [
                { "title": "World", "url": "/world" },
                { "title": "Economy", "url": "/economy" },
                { "title": "Tech", "url": "/tech" }
            ],
            "breadcrumbs": [
                { "title": "Home", "url": "/" },
                { "title": "World", "url": "/world" }
            ],
            "footerMenus": [
                { "title": "About", "url": "/about" },
                { "title": "Privacy", "url": "/privacy" }
            ],
            "articles": (0..5).map(|i| json!({
                "title": format!("Central bank policy update {i}"),
                "url": format!("https://daily.example/articles/{i}"),
                "summary": format!("Brief report on policy decision {i}")
            })).collect::<Vec<_>>()
        });
        let d2 = defaults_on(&paths(&general_news), "list top headlines", &[], "https://daily.example/world");
        assert!(d2.iter().any(|p| p == "articles[].title"), "expected articles[].title in {d2:?}");
        assert!(
            d2.iter().all(|p| !p.starts_with("headerNav") && !p.starts_with("breadcrumbs") && !p.starts_with("footerMenus")),
            "navigation/breadcrumbs/footer must not appear in defaults: {d2:?}"
        );

        // Explicit navigation goal still returns navigation links, and a menu-only response (e.g. restaurant menu)
        // keeps its menu list when no non-chrome list exists.
        let nav_goal = defaults_on(&all, "list navigation menu links", &[], "https://news.example/news");
        assert!(nav_goal.iter().any(|p| p.contains("navigation.")), "explicit navigation goal must keep navigation: {nav_goal:?}");
        let restaurant = json!({
            "menu": [
                { "name": "Pad Thai", "price": "$12.00" },
                { "name": "Green Curry", "price": "$14.00" },
                { "name": "Mango Sticky Rice", "price": "$8.00" }
            ]
        });
        let rest_d = defaults_on(&paths(&restaurant), "list dish names and prices", &[], "https://bistro.example/");
        assert!(rest_d.iter().any(|p| p == "menu[].name") && rest_d.iter().any(|p| p == "menu[].price"), "menu-only payload must keep menu[]: {rest_d:?}");
    }

    /// 5 Dec 2026 benchmark rerun (UNB-382): hotel search under a parameterised cache key (`search({"input":...})`)
    /// kept an all-zero `averagePricePerNight.amountUnformatted` and dropped real varying prices
    /// (`displayPrice.amountPerStay` and `blocks[].finalPrice.amount`). A field whose value is the same zero/empty
    /// for every item must not beat one with real varying values for the asked thing.
    #[test]
    fn an_all_zero_price_under_a_parameterised_key_never_beats_real_varying_prices() {
        let hotel = |n: u32, name: &str, price: f64| {
            json!({
                "__typename": "SearchResultProperty",
                "displayName": { "__typename": "FormattedText", "text": name },
                "location": { "displayLocation": format!("Paris {n}e"), "popularFreeDistrictName": format!("District {n}") },
                "basicPropertyData": {
                    "pageName": format!("hotel-paris-{n}"),
                    "location": { "city": "Paris" },
                    "photos": {
                        "main": {
                            "highResUrl": { "relativeUrl": format!("/img/hi/{n}.jpg") },
                            "lowResUrl": { "relativeUrl": format!("/img/lo/{n}.jpg") }
                        }
                    }
                },
                "blocks": [{
                    "blockId": { "roomId": format!("room-{n}") },
                    "finalPrice": { "__typename": "Price", "amount": price, "currency": "SGD" }
                }],
                "priceDisplayInfoIrene": {
                    "__typename": "PriceDisplayInfoIrene",
                    "useRoundedAmount": true,
                    "chargesInfo": { "__typename": "ChargesInfo", "translation": "Includes taxes and charges" },
                    "averagePricePerNight": {
                        "__typename": "Price",
                        "amount": "",
                        "amountRounded": "",
                        "amountUnformatted": 0,
                        "currency": "SGD"
                    },
                    "displayPrice": {
                        "__typename": "PriceDisplayAggregatedIrene",
                        "amountPerStay": {
                            "__typename": "Price",
                            "amount": format!("S${price:.0}"),
                            "amountRounded": format!("S${price:.0}"),
                            "amountUnformatted": price,
                            "currency": "SGD"
                        }
                    }
                }
            })
        };
        let cache_key = r#"search({"input":{"location":{"searchString":"Paris"},"nbAdults":2}})"#;
        let results = vec![
            hotel(1, "Hotel Istria by Magna Arbor", 245.5),
            hotel(2, "Royal Saint Michel", 312.0),
            hotel(3, "Hotel Muguet", 189.0),
            hotel(4, "Hotel Le Walt", 410.0),
            hotel(5, "Hotel Verneuil", 275.0),
        ];
        let answer = json!({
            "title": "Paris Stays",
            "state": {
                "ROOT_QUERY": {
                    "searchQueries": {
                        (cache_key): {
                            "__typename": "SearchResults",
                            "results": results
                        }
                    }
                }
            },
            "text": "Paris hotels ".repeat(300)
        });
        let goal = "search hotels in Paris for 2 adults with names, prices and links";
        let all = paths(&answer);
        let avg = all.iter().find(|f| f.path.ends_with(".averagePricePerNight.amountUnformatted")).expect("averagePricePerNight path");
        let stay = all.iter().find(|f| f.path.ends_with(".displayPrice.amountPerStay.amountUnformatted")).expect("amountPerStay path");
        assert!(!avg.varies, "all-zero averagePricePerNight must not vary");
        assert!(stay.varies, "real varying amountPerStay under search() must have varies=true");

        let chosen = defaults_on(&all, goal, &["Paris".into()], "https://stays.example/searchresults.html?ss=Paris");
        assert!(!chosen.iter().any(|p| p.ends_with(".averagePricePerNight.amountUnformatted")), "all-zero price must not win defaults: {chosen:?}");
        assert!(
            chosen.iter().any(|p| p.contains(".displayPrice.amountPerStay.") || p.ends_with(".blocks[].finalPrice.amount")),
            "real varying price must be kept: {chosen:?}"
        );
        assert!(chosen.iter().any(|p| p.ends_with(".displayName.text")), "hotel displayName.text must be kept: {chosen:?}");
        let (kept, _) = shown_for(&answer, &chosen, &[], goal);
        let kept_text = kept.to_string();
        assert!(kept_text.contains("245") && kept_text.contains("312") && kept_text.contains("Hotel Istria"), "projected answer must carry real prices and names: {kept_text}");

        // General class: when no direct record price varies (only an all-zero direct price exists),
        // a varying price inside a single-element sub-list (`blocks[].finalPrice.amount`) must still beat the all-zero field.
        let mut sub_only = answer.clone();
        for item in sub_only["state"]["ROOT_QUERY"]["searchQueries"][cache_key]["results"].as_array_mut().unwrap() {
            item["priceDisplayInfoIrene"].as_object_mut().unwrap().remove("displayPrice");
        }
        let sub_all = paths(&sub_only);
        let sub_chosen = defaults_on(&sub_all, goal, &["Paris".into()], "https://stays.example/searchresults.html?ss=Paris");
        assert!(!sub_chosen.iter().any(|p| p.ends_with(".averagePricePerNight.amountUnformatted")), "all-zero direct price must not beat varying blocks[].finalPrice.amount: {sub_chosen:?}");
        assert!(sub_chosen.iter().any(|p| p.ends_with(".blocks[].finalPrice.amount")), "varying sub-list price must be kept: {sub_chosen:?}");

        // `any_short_at` must also traverse parameterised `()` keys so a record name long in row 0 and short in row 1 keeps `short = true`.
        let mut long_first = answer.clone();
        long_first["state"]["ROOT_QUERY"]["searchQueries"][cache_key]["results"][0]["displayName"]["text"] = json!("Very Long Hotel Name ".repeat(12));
        let long_all = paths(&long_first);
        let name_field = long_all.iter().find(|f| f.path.ends_with(".displayName.text")).expect("displayName.text");
        assert!(name_field.short, "short name in subsequent records under search() must set short=true");

        // Same-depth non-zero money beats same-depth zero placeholders (numeric or formatted), while a shallower real
        // zero `price: 0` on discounted/free items is never replaced by a deeper non-varying `original.price: 180`.
        let one_item = json!({
            "items": [{ "name": "Room A", "averagePrice": 0, "priceText": "$0.00", "price": 180 }]
        });
        let one_chosen = defaults_on(&paths(&one_item), "search rooms with names and prices", &[], "https://stays.example/");
        assert!(one_chosen.iter().any(|p| p == "items[].price"), "same-depth non-zero price must beat zero placeholder: {one_chosen:?}");
        assert!(!one_chosen.iter().any(|p| p == "items[].priceText"), "formatted zero money must not beat real price: {one_chosen:?}");
        let discounted_free = json!({
            "items": [
                { "name": "Free Item A", "price": 0, "original": { "price": 180 } },
                { "name": "Free Item B", "price": 0, "original": { "price": 180 } }
            ]
        });
        let free_discount_chosen = defaults_on(&paths(&discounted_free), "list items with names and prices", &[], "https://shop.example/");
        assert!(free_discount_chosen.iter().any(|p| p == "items[].price"), "real zero price must stay preferred: {free_discount_chosen:?}");
        assert!(
            !free_discount_chosen.iter().any(|p| p == "items[].original.price"),
            "deeper undiscounted original.price must not replace zero price: {free_discount_chosen:?}"
        );
        let free_items = json!({
            "items": [{ "name": "Free A", "price": 0 }, { "name": "Free B", "price": 0 }]
        });
        let free_chosen = defaults_on(&paths(&free_items), "search free apps with names and prices", &[], "https://apps.example/");
        assert!(free_chosen.iter().any(|p| p == "items[].price"), "all-zero fallback still keeps price when no non-zero exists: {free_chosen:?}");
        // Non-money uniform zero fields (e.g. `offset: 0`) must stay preferred over deeper non-zero nested fields.
        let offsets = json!({
            "items": [
                { "name": "Sensor A", "offset": 0, "calibration": { "offset": 10 } },
                { "name": "Sensor B", "offset": 0, "calibration": { "offset": 10 } }
            ]
        });
        let offset_chosen = defaults_on(&paths(&offsets), "list sensor names and offsets", &[], "https://sensors.example/");
        assert!(offset_chosen.iter().any(|p| p == "items[].offset"), "valid zero non-money field must be kept: {offset_chosen:?}");
        assert!(
            !offset_chosen.iter().any(|p| p == "items[].calibration.offset"),
            "nested non-zero field must not displace direct zero non-money field: {offset_chosen:?}"
        );
    }

    #[test]
    fn exact_non_bool_and_menu_content_preferences_hold() {
        // Non-boolean stargazerCount beats boolean canStar for both "stars" and "stargazers".
        let repos = json!({
            "items": [
                { "name": "alpha", "canStar": true, "stargazerCount": 1200 },
                { "name": "beta", "canStar": false, "stargazerCount": 4300 }
            ]
        });
        let by_stars = defaults_on(&paths(&repos), "list repositories with stars", &[], "https://code.example/");
        assert!(by_stars.iter().any(|p| p == "items[].stargazerCount"), "stargazerCount must win: {by_stars:?}");
        assert!(!by_stars.iter().any(|p| p == "items[].canStar"), "boolean canStar must not displace stargazerCount: {by_stars:?}");
        let by_stargazers = defaults_on(&paths(&repos), "list repositories with stargazers", &[], "https://code.example/");
        assert!(by_stargazers.iter().any(|p| p == "items[].stargazerCount"), "exact stargazerCount must win: {by_stargazers:?}");
        assert!(!by_stargazers.iter().any(|p| p == "items[].canStar"), "boolean canStar must be excluded: {by_stargazers:?}");

        // Exact `editorial.headline` beats shallower alias `title` when goal explicitly asks for headlines.
        let stories = json!({
            "items": [
                { "title": "Desk A", "editorial": { "headline": "Rate decision shakes markets" } },
                { "title": "Desk B", "editorial": { "headline": "Grid storage hits record" } }
            ]
        });
        let headline_d = defaults_on(&paths(&stories), "list top headlines", &[], "https://news.example/");
        assert!(
            headline_d.iter().any(|p| p == "items[].editorial.headline"),
            "exact editorial.headline must not be displaced by shallower title alias: {headline_d:?}"
        );

        // CamelCase navigation goal (`headerNav`) keeps navigation lists, and a restaurant `menu[]` beside `hours[]` is not dropped.
        let with_nav = json!({
            "headerNav": [
                { "title": "World", "url": "/world" },
                { "title": "Tech", "url": "/tech" }
            ],
            "articles": [
                { "title": "Story 1", "url": "/s/1" },
                { "title": "Story 2", "url": "/s/2" }
            ]
        });
        let camel_nav = defaults_on(&paths(&with_nav), "list headerNav links", &[], "https://daily.example/");
        assert!(camel_nav.iter().any(|p| p.starts_with("headerNav[]")), "camelCase headerNav goal must keep headerNav: {camel_nav:?}");

        let bistro = json!({
            "hours": [
                { "day": "Mon", "open": "11:00" },
                { "day": "Tue", "open": "11:00" }
            ],
            "menu": [
                { "name": "Pad Thai", "price": "$12.00" },
                { "name": "Green Curry", "price": "$14.00" },
                { "name": "Mango Sticky Rice", "price": "$8.00" }
            ]
        });
        let bistro_d = defaults_on(&paths(&bistro), "list dish names and prices", &[], "https://bistro.example/");
        assert!(
            bistro_d.iter().any(|p| p == "menu[].name") && bistro_d.iter().any(|p| p == "menu[].price"),
            "restaurant menu[] beside hours[] must not be stripped as site chrome: {bistro_d:?}"
        );
    }

    /// 5 Dec 2026 benchmark rerun (T11, UNB-386): a single-element outer tuple envelope (`[[key, {filters, results}]]`)
    /// whose filter chip echoes the city query must not hijack `main_list` away from the real multi-record listings
    /// array inside it, or price fields from sibling lists crowd out every listing's title.
    #[test]
    fn a_single_element_outer_envelope_echoing_the_query_never_displaces_its_multi_record_list() {
        let stay = |id: usize, title: &str, price: &str| json!({
            "id": format!("stay-{id}"),
            "title": title,
            "nameLocalized": { "text": format!("{title} near station {id}") },
            "avgRating": format!("4.8{id}"),
            "structuredDisplayPrice": {
                "primaryLine": {
                    "price": price,
                    "accessibilityLabel": format!("{price} for 1 night"),
                    "orderedComponents": [{ "originalPrice": "$80 SGD" }, { "discountedPrice": price }]
                },
                "explanationData": {
                    "priceDetails": [{ "items": [{ "priceString": price, "description": "1 night" }] }]
                }
            }
        });
        let stays = vec![
            stay(1, "Rental unit in Naniwa Ward", "$48 SGD"),
            stay(2, "Serviced apartment in Nishinari Ward", "$40 SGD"),
            stay(3, "Studio in Chuo Ward", "$62 SGD"),
            stay(4, "Guest room in Kita Ward", "$55 SGD"),
        ];
        let answer = json!({
            "niobeClientData": [[
                "StaysSearch:abc",
                {
                    "data": {
                        "staysSearch": {
                            "filters": { "filterState": [{ "value": { "stringValue": "Osaka" } }, { "value": { "stringValue": "homes" } }] },
                            "searchResults": stays,
                            "interleaved": stays,
                            "mapSearchResults": stays
                        }
                    }
                }
            ]]
        });
        let all = paths(&answer);
        let chosen = defaults_on(
            &all,
            "search stays in Osaka with listing names, prices and links",
            &["Osaka".to_string()],
            "https://www.stays.example/s/Osaka/homes",
        );
        assert!(
            chosen.iter().any(|p| p.ends_with(".title")),
            "multi-record stays list must keep listing titles beside prices: {chosen:?}"
        );
        assert!(
            chosen.iter().any(|p| p.contains("structuredDisplayPrice")),
            "multi-record stays list must keep listing prices: {chosen:?}"
        );
    }

    /// 4 Dec 2026 fresh-install benchmark / 5 Dec 2026 post-C+F+G rerun (T30, UNB-392):
    /// an IMDb title page answers its rating (`9.3`), not site-brand header or i18n translation strings.
    #[test]
    fn an_imdb_title_page_answers_its_rating_not_translation_strings() {
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/answers/title-state-and-titles-like-it.json"),
        )
        .unwrap();
        let mut answer: Value = serde_json::from_str(&text).unwrap();
        let mut resources = Map::new();
        for key in [
            "accountSettings_email_preferences_imdb_info_account_only_label",
            "accountSettings_email_preferences_imdb_info_page_title",
            "accountSettings_email_preferences_imdb_info_send_me_radio_label",
            "accountSettings_imdb_faq_link_text",
            "accountSettings_imdb_pro_account_link_text",
            "chart_imdb_charts",
            "chart_sidebar_insights_avg_imdb",
            "chart_sidebar_insights_avg_imdb_aria",
            "chart_sidebar_insights_avg_imdb_star_aria",
            "common_affiliate_update_imdb_policy",
            "common_ariaLabels_IMDbRating",
            "common_imdb_app",
            "common_imdb_pro",
            "common_sort_by_imdb_rating",
            "conversionPage_imdb_account_label",
            "footer_imdb_copyright",
            "user_profile_imdb_watch_history",
            "user_settings_imdb_notifications",
        ] {
            resources.insert(key.into(), json!(format!("IMDb rating: {{rating}} ({key})")));
        }
        resources.insert("common_title".into(), json!("Title"));
        resources.insert("accountSettings_privacy_settings_ratings_heading".into(), json!("Ratings"));
        resources.insert("accountSettings_blocked_users_count".into(), json!("{count} blocked users"));
        resources.insert("active_user_card_logged_out_body".into(), json!("Sign in"));
        let page_props = answer["props"]["pageProps"].as_object_mut().unwrap();
        page_props.insert(
            "requestContext".into(),
            json!({
                "headers": {
                    "x-amzn-waf-imdb-opf-present": "true",
                    "user-agent": "Mozilla/5.0"
                }
            }),
        );
        page_props.insert(
            "translationContext".into(),
            json!({ "i18n": { "translations": { "default": { "resources": Value::Object(resources) } } } }),
        );
        let goal = "IMDb user rating out of 10 for The Shawshank Redemption";
        let page = "https://www.imdb.com/title/tt0111161/";
        let chosen = defaults_on(&paths(&answer), goal, &["title".into(), "tt0111161".into()], page);
        assert!(
            chosen.iter().any(|p| p == "props.pageProps.aboveTheFoldData.ratingsSummary.aggregateRating"),
            "IMDb title page must keep aggregateRating 9.3, got: {chosen:?}"
        );
        assert!(
            !chosen.iter().any(|p| p.contains("translationContext.i18n.translations")),
            "i18n translation templates must not crowd out the rating, got: {chosen:?}"
        );
        assert_eq!(
            project(&answer, &chosen)["props"]["pageProps"]["aboveTheFoldData"]["ratingsSummary"]["aggregateRating"],
            9.3
        );

        // General check on a non-IMDb Next.js single-item page with brand config + i18n keys ahead of its score.
        let mut brand_config = Map::new();
        let mut i18n_strings = Map::new();
        for i in 0..18 {
            brand_config.insert(format!("acme_banner_{i}"), json!(format!("Acme feature {i}")));
            i18n_strings.insert(format!("acme_score_label_{i}"), json!(format!("Acme score: {{score}} {i}")));
        }
        let other = json!({
            "props": {
                "pageProps": {
                    "slug": "elden-ring",
                    "siteConfig": Value::Object(brand_config),
                    "i18n": { "translations": { "resources": Value::Object(i18n_strings) } },
                    "item": {
                        "id": "elden-ring",
                        "title": "Elden Ring",
                        "scoreSummary": { "userScore": 9.1, "criticScore": 96 }
                    }
                }
            }
        });
        let other_chosen = defaults_on(
            &paths(&other),
            "Acme user score out of 10 for Elden Ring",
            &["game".into(), "elden-ring".into()],
            "https://www.acme.example/game/elden-ring/",
        );
        assert!(
            other_chosen.iter().any(|p| p == "props.pageProps.item.scoreSummary.userScore"),
            "brand/i18n keys must not crowd out asked score on another Next.js page: {other_chosen:?}"
        );
        assert!(
            !other_chosen.iter().any(|p| p.contains(".i18n.translations.")),
            "i18n translation keys must not be returned on another Next.js page: {other_chosen:?}"
        );
    }

    /// 4 Dec 2026 fresh-install benchmark / 5 Dec 2026 post-C+F+G rerun (T11, UNB-392):
    /// when a stay search replay only echoes the city query in `filters.filterState[]` while stay titles name wards,
    /// the filter array must not hijack `main_list` and crowd `searchResults[].title` / `mapSearchResults[].title` out.
    #[test]
    fn stay_search_results_keep_listing_titles_when_only_filter_chips_echo_the_city() {
        let stay = |id: usize, title: &str, name: &str, price: &str, total: &str| json!({
            "title": title,
            "nameLocalized": { "localizedStringWithTranslationPreference": name },
            "avgRatingA11yLabel": format!("4.8{id} out of 5 average rating"),
            "demandStayListing": { "id": format!("listing-{id}"), "nameLocale": "en-SG" },
            "contextualPictures": [{ "picture": format!("https://img.stays.example/{id}.jpg") }],
            "structuredDisplayPrice": {
                "primaryLine": {
                    "price": total,
                    "accessibilityLabel": format!("{total} for 5 nights"),
                    "orderedComponents": [{ "originalPrice": "$520 SGD" }, { "discountedPrice": total }]
                },
                "explanationData": {
                    "priceDetails": [{
                        "items": [
                            { "priceString": price, "description": format!("5 nights x {price}") },
                            { "priceString": "-$30 SGD", "description": "Long stay discount" }
                        ]
                    }]
                }
            }
        });
        let stays = vec![
            stay(1, "Rental unit in Naniwa Ward", "Namba 1 Station Apartment", "$104 SGD", "$484 SGD"),
            stay(2, "Serviced apartment in Nishinari Ward", "Hotel THE ONE Shin-imamiya", "$82 SGD", "$390 SGD"),
            stay(3, "Studio in Chuo Ward", "WONZ HOTEL Double Room", "$95 SGD", "$445 SGD"),
            stay(4, "Guest room in Kita Ward", "Umeda Sky Loft", "$110 SGD", "$520 SGD"),
        ];
        let answer = json!({
            "niobeClientData": [[
                "StaysSearch:replay",
                {
                    "data": {
                        "presentation": {
                            "staysSearch": {
                                "results": {
                                    "filters": {
                                        "filterState": [
                                            { "key": "query", "value": { "stringValue": "Osaka", "__typename": "StringFilterValue" } },
                                            { "key": "placeId", "value": { "stringValue": "ChIJ4eIGNFXmAGAR5y9q5G7BW8U", "__typename": "StringFilterValue" } },
                                            { "key": "searchMode", "value": { "stringValue": "regular_search", "__typename": "StringFilterValue" } },
                                            { "key": "tab", "value": { "stringValue": "homes", "__typename": "StringFilterValue" } }
                                        ]
                                    },
                                    "searchResults": stays,
                                    "staysSearchAnnouncements": [
                                        { "media": { "lottie": { "iconUrl": "https://assets.stays.example/a.json" } } },
                                        { "media": { "lottie": { "iconUrl": "https://assets.stays.example/b.json" } } }
                                    ],
                                    "sectionConfiguration": {
                                        "pageTitleSections": {
                                            "sections": [
                                                { "sectionData": { "educationMessage": { "animatedIcon": { "iconUrl": "https://assets.stays.example/c.json" } } } },
                                                { "sectionData": { "educationMessage": { "animatedIcon": { "iconUrl": "https://assets.stays.example/d.json" } } } }
                                            ]
                                        },
                                        "interleavedSections": {
                                            "sections": [
                                                { "sectionData": { "content": { "text": { "title": "$70 - $1,200" } } } },
                                                { "sectionData": { "content": { "text": { "title": "$90 - $1,500" } } } }
                                            ]
                                        }
                                    }
                                },
                                "mapResults": {
                                    "mapSearchResults": stays
                                }
                            }
                        }
                    }
                }
            ]]
        });
        let chosen = defaults_on(
            &paths(&answer),
            "search stays in Osaka with listing names, prices and links",
            &["Osaka".into(), "homes".into()],
            "https://www.stays.example/s/Osaka/homes",
        );
        assert!(
            !chosen.iter().any(|p| p.contains("filterState")),
            "filterState must not hijack main_list, got: {chosen:?}"
        );
        assert!(
            chosen.iter().any(|p| p.ends_with("searchResults[].title") || p.ends_with("mapSearchResults[].title")),
            "stay search must keep searchResults[].title or mapSearchResults[].title, got: {chosen:?}"
        );
        assert!(
            chosen.iter().any(|p| p.contains("structuredDisplayPrice")),
            "stay search must keep stay prices, got: {chosen:?}"
        );
    }

    /// A record inside a list named for the goal's word holds it: a page's listing links are listings even though
    /// their own keys are `text` and `url` (etsy.com, 10 December 2026).
    #[test]
    fn a_field_inside_a_list_named_for_the_goal_holds_it() {
        let listings = goal::fields("search Etsy listings");
        let word = listings.iter().find(|w| w.word == "listings").expect("the goal asks for listings");
        let in_list = Field { path: "output.listingCards.links[].text".into(), kind: "text", example: None, asking: None, whole: None, sole: false, most: 0, short: false, varies: false };
        assert!(names_the_list(&in_list.path, "listings"), "the list it sits in is named for listings");
        assert!(holds(&in_list, word), "so the field is judged as holding it");
        let elsewhere = Field { path: "meta.flags[].text".into(), kind: "text", example: None, asking: None, whole: None, sole: false, most: 0, short: false, varies: false };
        assert!(!names_the_list(&elsewhere.path, "listings"), "an unrelated list names nothing of the goal");
        assert!(!holds(&elsewhere, word), "and a field inside it holds nothing of the goal");
    }
}
