//! A route's graph as a body of holes and ways (`unbrowse_route`), and the world a call fills that body in.
//!
//! The rebuild (`docs/REBUILD.md`) learns to one body and calls from it. Until the learner writes that body itself,
//! every route the node holds is a [`Graph`], and [`from_graph`] says the same thing in the body's words: each way a
//! value is made today (`graph::Class`, a caller's value held in a longer one, a signature's recipe) is an
//! expression, and each place replay quietly sent nothing or fell back to the jar is a second way of the same hole.
//!
//! [`shadow`] holds the two to each other. While a replay runs, the body made from its graph is filled for the same
//! call, and the request it builds must be the request replay built, byte for byte. Nothing is sent twice: the body
//! is filled from the replies replay already has. In this crate's own tests a difference fails the test, so every
//! test of replay is a test of the filler; in a running node it is a line in the log, and only when
//! `UNBROWSE_FILL_SHADOW` is set.

use std::collections::{HashMap, HashSet};

use unbrowse_route as route;
use unbrowse_route::{Expr, Place, Way};

use crate::graph::{Body, Class, Field, Graph, Held, Step, Wrap, Written};
use crate::provenance::At;
use crate::replay::{Fetch, ReplayError, Request};
use crate::signing::{Algo, Part, Recipe};
use crate::slots::Loc;
use crate::trace::Exchange;

/// A step's name in the body made from a graph: the exchange its replies are kept under.
pub fn step_id(exchange: usize) -> String {
    format!("x{exchange}")
}

pub(crate) fn exchange_of(step: &str) -> Option<usize> {
    step.strip_prefix('x')?.parse().ok()
}

pub fn place_of(loc: &Loc) -> Place {
    match loc {
        Loc::Path(i) => Place::Path(*i),
        Loc::Query(k) => Place::Query(k.clone()),
        Loc::Header(k) => Place::Header(k.clone()),
        Loc::Cookie(k) => Place::Cookie(k.clone()),
        Loc::Json(p) => Place::Json(p.clone()),
        Loc::Form(k) => Place::Form(k.clone()),
        Loc::Part(n, p) => Place::Part(n.clone(), p.clone()),
        Loc::Url => Place::Url,
    }
}

pub(crate) fn at_of(at: &At) -> route::At {
    match at {
        At::Json { pointer } => route::At::Json { pointer: pointer.clone() },
        At::Header { name } => route::At::Header { name: name.clone() },
        At::HeaderQuery { name, key } => route::At::HeaderQuery { name: name.clone(), key: key.clone() },
        At::SetCookie { name } => route::At::SetCookie { name: name.clone() },
        At::Text { before, after, nth } => route::At::Text { before: before.clone(), after: after.clone(), nth: *nth },
        At::RequestHeader { name } => route::At::RequestHeader { name: name.clone() },
        At::RequestJson { pointer } => route::At::RequestJson { pointer: pointer.clone() },
        At::RequestForm { name } => route::At::RequestForm { name: name.clone() },
        At::RequestPart { name, pointer } => route::At::RequestPart { name: name.clone(), pointer: pointer.clone() },
    }
}

pub(crate) fn at_back(at: &route::At) -> At {
    match at {
        route::At::Json { pointer } => At::Json { pointer: pointer.clone() },
        route::At::Header { name } => At::Header { name: name.clone() },
        route::At::HeaderQuery { name, key } => At::HeaderQuery { name: name.clone(), key: key.clone() },
        route::At::SetCookie { name } => At::SetCookie { name: name.clone() },
        route::At::Text { before, after, nth } => At::Text { before: before.clone(), after: after.clone(), nth: *nth },
        route::At::RequestHeader { name } => At::RequestHeader { name: name.clone() },
        route::At::RequestJson { pointer } => At::RequestJson { pointer: pointer.clone() },
        route::At::RequestForm { name } => At::RequestForm { name: name.clone() },
        route::At::RequestPart { name, pointer } => At::RequestPart { name: name.clone(), pointer: pointer.clone() },
    }
}

fn how_of(written: Written) -> route::How {
    match written {
        Written::Plain => route::How::Plain,
        Written::Json => route::How::Json,
        Written::Percent => route::How::Percent,
        Written::Plus => route::How::Plus,
        Written::Upper => route::How::Upper,
        Written::Lower => route::How::Lower,
        Written::Dashed => route::How::Dashed,
    }
}

fn wrap_of(wrap: Wrap) -> route::Wrap {
    match wrap {
        Wrap::Base64 => route::Wrap::Base64,
        Wrap::Base64NoPad => route::Wrap::Base64NoPad,
        Wrap::Base64Url => route::Wrap::Base64Url,
        Wrap::Base64UrlNoPad => route::Wrap::Base64UrlNoPad,
    }
}

fn algo_of(algo: Algo) -> route::Algo {
    match algo {
        Algo::Md5 => route::Algo::Md5,
        Algo::Sha1 => route::Algo::Sha1,
        Algo::Sha256 => route::Algo::Sha256,
    }
}

/// A recipe as what it is: a digest over parts of the request and the session, joined.
pub fn recipe_expr(recipe: &Recipe) -> Expr {
    let sent = |part: route::Sent| Expr::Sent { part };
    let parts = recipe
        .parts
        .iter()
        .map(|part| match part {
            Part::Path => sent(route::Sent::Path),
            Part::Method => sent(route::Sent::Method),
            Part::Body => sent(route::Sent::Body),
            Part::Cookie { name } => sent(route::Sent::Cookie(name.clone())),
            Part::Constant { value } => Expr::text(value.as_str()),
            Part::Fresh { template } => Expr::Stamp { form: template.clone() },
            Part::Query { key } => sent(route::Sent::Query(key.clone())),
            Part::Header { name } => sent(route::Sent::Header(name.clone())),
            Part::CookiePiece { name, separator, index } => Expr::Piece { of: Box::new(sent(route::Sent::Cookie(name.clone()))), split: separator.clone(), index: *index },
        })
        .collect();
    Expr::Hash { algo: algo_of(recipe.algo), of: Box::new(Expr::Join { parts, with: recipe.separator.clone() }) }
}

/// The ways one field of a step is made, cheapest first.
fn ways_of(graph: &Graph, step: &Step, loc: &Loc, class: &Class, open: &mut bool) -> Vec<Way> {
    let way = |rung: u8, expr: Expr| Way { rung, expr };
    let nothing = |after: Option<usize>| Way { rung: 0, expr: Expr::Nothing { after: after.map(step_id) } };
    match class {
        Class::Input { name, default, optional, .. } => vec![way(0, Expr::Slot { name: name.clone(), or: default.clone(), optional: *optional })],
        // A cookie another node's body names is the owner's only where the jar's cookies go.
        Class::Minted { name } => vec![way(0, Expr::Cookie { name: name.clone(), here: step.foreign && matches!(loc, Loc::Cookie(_)) })],
        Class::Constant { value, .. } => vec![way(0, Expr::text(value.as_str()))],
        Class::Unconfirmed { value } => {
            *open = true;
            vec![way(0, Expr::text(value.as_str()))]
        }
        Class::Derived { origin } => {
            // A text span of a page the caller addresses is a sighting. The value is the page's own function; when
            // that function cannot make a value for this request, fail closed to the browser instead of recalling the
            // first learn's value for a changed caller input, and the span is not a way (`route.value-dag`).
            if let Some(producer) = sighting_producer(graph, step, loc, class) {
                if let Some(made) = producer.function.as_ref().and_then(function_way) {
                    return vec![way(2, made)];
                }
            }
            let read = Expr::Read { step: step_id(origin.exchange), at: at_of(&origin.at) };
            let read = match &origin.wrap {
                Some((before, after)) => Expr::Join { parts: vec![Expr::text(before.as_str()), read, Expr::text(after.as_str())], with: String::new() },
                None => read,
            };
            let mut ways = vec![way(0, read)];
            // What a call does when the reply does not hold the value, each a way of its own. A cookie is the
            // session's, and the jar's copy stands in. A step the page makes takes the page's request whole. A leaf
            // the request's own template leaves empty is sent empty. A list read off a shorter list is shorter. A
            // header a reply's header filled is left out when that step was answered another way.
            match loc {
                Loc::Cookie(name) => ways.push(way(0, Expr::Cookie { name: name.clone(), here: true })),
                _ if graph.page.is_some() && step.is_page_signed() => ways.push(nothing(None)),
                _ if crate::replay::template_is_null(step, loc) => ways.push(nothing(None)),
                _ if crate::replay::follows_a_list(step, loc, origin.exchange) => ways.push(nothing(Some(origin.exchange))),
                Loc::Header(_) if matches!(origin.at, At::Header { .. }) => ways.push(nothing(Some(origin.exchange))),
                _ => {}
            }
            // And the last way: what the walk read for it, where a fresh answer does not hold the place, kept by the
            // graph (`Step::fallback`). A page's own load is what a browser would have had; a value the walk really
            // read is no value made up, so a call for another word is not refused for one the page left out.
            if let Some(seen) = step.fallback(loc) {
                ways.push(way(0, Expr::text(seen)));
            }
            ways
        }
        // The page's own code makes it, and the step's request is the page's (rung 3 and below): nothing of this
        // body's is sent in its place.
        Class::Computed | Class::Script { .. } => vec![Way { rung: 3, expr: Expr::Nothing { after: None } }],
        Class::Piece { input, from, len } => vec![way(0, Expr::Slice { of: Box::new(Expr::Given { name: input.clone() }), from: *from, len: *len })],
        Class::Recipe { recipe } => vec![way(1, recipe_expr(recipe))],
        // The caller's cookie where the walker's stood, nothing where the jar holds none (`Class::cookie_in`).
        Class::CookieIn { template, name } => {
            let mut parts = Vec::new();
            for (n, piece) in template.split(crate::graph::COOKIE_IN).enumerate() {
                if n > 0 {
                    parts.push(Expr::Else { of: Box::new(Expr::Cookie { name: name.clone(), here: false }), or: String::new() });
                }
                if !piece.is_empty() {
                    parts.push(Expr::text(piece));
                }
            }
            vec![way(0, Expr::Join { parts, with: String::new() })]
        }
        Class::Generated { program, evidence } => vec![way(2, Expr::Program { source: program.clone(), evidence: serde_json::to_value(evidence).ok() })],
        Class::Fresh { value, id, clock } => {
            let clock = match clock {
                crate::fresh::Clock::Millis => route::Clock::Millis,
                crate::fresh::Clock::Seconds => route::Clock::Seconds,
                crate::fresh::Clock::Random => route::Clock::Random,
            };
            if id.is_empty() {
                return vec![way(0, Expr::text(value.as_str()))];
            }
            // The walked value with a new reading wherever the walk's id stood.
            let mut parts = Vec::new();
            for (n, piece) in value.split(id.as_str()).enumerate() {
                if n > 0 {
                    parts.push(Expr::Fresh { id: id.clone(), clock });
                }
                if !piece.is_empty() {
                    parts.push(Expr::text(piece));
                }
            }
            vec![way(0, Expr::Join { parts, with: String::new() })]
        }
        Class::File { name, of } => {
            let fact = match of {
                crate::upload::FileFact::Size => route::FileFact::Size,
                crate::upload::FileFact::Name => route::FileFact::Name,
            };
            vec![way(0, Expr::File { slot: name.clone(), fact })]
        }
    }
}

/// `expr` with what the caller gives now written where the walk's own value stood inside it.
fn held_in(expr: Expr, held: &Held) -> Expr {
    Expr::Swap {
        within: Box::new(expr),
        was: held.sits.clone(),
        now: Box::new(Expr::Written { of: Box::new(Expr::Given { name: held.input.clone() }), how: how_of(held.written) }),
        inside: held.inside.map(wrap_of),
    }
}

fn form_of(step: &Step, body: &Body) -> route::Form {
    match body {
        Body::Json { template, types } => route::Form::Json { template: template.clone(), types: types.clone(), follows: crate::replay::followed_lists(step) },
        Body::Form { fields } => route::Form::Fields { fields: fields.clone() },
        Body::Multipart { boundary, parts } => route::Form::Multipart {
            boundary: boundary.clone(),
            parts: parts
                .iter()
                .map(|p| route::Part { name: p.name.clone(), filename: p.filename.clone(), content_type: p.content_type.clone(), text: p.text.clone(), json: p.json.clone(), types: p.types.clone() })
                .collect(),
        },
        Body::Other => route::Form::Other,
        Body::Upload { input, protocol, content_type } => route::Form::Upload { slot: input.clone(), protocol: serde_json::to_value(protocol).unwrap_or_default(), content_type: content_type.clone() },
    }
}

/// The way a function of the page's own script makes a value (`route.value-dag`): the export, handed what the page
/// handed it, each a part of the request as it is sent or a literal. None for a function handed something no part of
/// a request says as a text (the headers as an object): the page makes that value.
fn function_way(f: &crate::graph::PageFunction) -> Option<Expr> {
    use crate::graph::Arg;
    let args = f
        .args
        .iter()
        .map(|a| match a {
            Arg::Literal { value } => Some(Expr::text(value.as_str())),
            Arg::Call { field } => sent_of(*field).map(|part| Expr::Sent { part }),
        })
        .collect::<Option<Vec<Expr>>>()?;
    Some(Expr::Function { module: f.module.clone(), export: f.export.clone(), args })
}

/// One field of the call, as a part of the request the body's filler reads (`Built::part`). None for the headers as
/// an object: no part of a request says them as a text.
fn sent_of(field: crate::graph::CallField) -> Option<route::Sent> {
    use crate::graph::CallField::*;
    Some(match field {
        Origin => route::Sent::Origin,
        Host => route::Sent::Host,
        Path => route::Sent::Pathname,
        Method => route::Sent::Method,
        Url => route::Sent::Address,
        Search => route::Sent::Search,
        Body => route::Sent::Body,
        Headers => return None,
    })
}

/// A text span of a page whose address the caller fills, where this step names a function of the page for the same
/// place. The span is a sighting; the function is the producer (`route.value-dag`). None when the function's
/// arguments are not parts of the request, so the span stays the way.
pub(crate) fn sighting_producer<'a>(graph: &'a Graph, step: &'a Step, loc: &Loc, class: &Class) -> Option<&'a crate::graph::PageProducer> {
    let Class::Derived { origin } = class else { return None };
    if !matches!(origin.at, At::Text { .. }) {
        return None;
    }
    let earlier = graph.steps.iter().find(|s| s.exchange == origin.exchange)?;
    if !crate::replay::caller_fills_the_address(earlier) {
        return None;
    }
    let producer = step.page_producers.iter().find(|p| &p.loc == loc)?;
    function_way(producer.function.as_ref()?)?;
    Some(producer)
}

/// Whether every caller input in `graph` (`Class::Input`, `Class::Piece`, and embedded `Held`) matches the value
/// recorded during the walk (or is omitted when optional with no default). File/upload routes and required inputs
/// lacking a recorded default return `false` (fail closed), matching `docs/design/complete-call.md` §1 ("Recall the
/// first learn's value only while the inputs match. Then the browser.").
pub(crate) fn inputs_match_walk(graph: &Graph, inputs: &HashMap<String, String>) -> bool {
    let mut defaults: HashMap<&str, Option<&str>> = HashMap::new();
    let mut required: HashSet<&str> = HashSet::new();
    for s in &graph.steps {
        if matches!(s.body, Some(Body::Upload { .. })) {
            return false;
        }
        for f in &s.fields {
            match &f.class {
                Class::File { .. } => return false,
                Class::Input { name, default, optional, .. } => {
                    if !*optional {
                        required.insert(name.as_str());
                    }
                    match (defaults.get(name.as_str()).copied().flatten(), default.as_deref()) {
                        (Some(prev), Some(curr)) if prev != curr => return false,
                        (None, Some(curr)) => {
                            defaults.insert(name.as_str(), Some(curr));
                        }
                        (None, None) => {
                            defaults.entry(name.as_str()).or_insert(None);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
    let held_names: HashSet<&str> = graph.steps.iter().flat_map(|s| &s.held).map(|h| h.input.as_str()).collect();
    if required.iter().any(|name| {
        defaults.get(name).copied().flatten().is_none()
            && !(held_names.contains(name) && !inputs.contains_key(*name))
    }) {
        return false;
    }
    for (&name, &walked) in &defaults {
        match (inputs.get(name), walked) {
            (None, _) => {}
            (Some(given), Some(expected)) if given == expected => {}
            _ => return false,
        }
    }
    for s in &graph.steps {
        for f in &s.fields {
            if let Class::Piece { input, .. } = &f.class {
                if let Some(given) = inputs.get(input.as_str()) {
                    if !matches!(defaults.get(input.as_str()), Some(Some(expected)) if given == *expected) {
                        return false;
                    }
                }
            }
        }
        for h in &s.held {
            if let Some(given) = inputs.get(h.input.as_str()) {
                if given != &h.sits && h.written.write(given) != h.sits {
                    return false;
                }
            }
        }
    }
    true
}

fn is_body_sighting_hole(body: &route::Step, loc: &Loc) -> bool {
    let place = place_of(loc);
    body.holes.iter().any(|h| {
        h.at == place
            && h.recalled_at().is_none()
            && h.ways.iter().any(|w| matches!(w.expr, Expr::Function { .. }))
    })
}

/// Whether `loc` on `step` is a sighting producer hole (in either full-graph or stored-body replay) whose walked
/// value may be recalled only when [`inputs_match_walk`] holds.
pub(crate) fn is_sighting_hole(
    body_step: Option<&route::Step>,
    graph: &Graph,
    step: &Step,
    loc: &Loc,
) -> bool {
    step.fields
        .iter()
        .any(|f| &f.loc == loc && sighting_producer(graph, step, &f.loc, &f.class).is_some())
        || body_step.is_some_and(|b| is_body_sighting_hole(b, loc))
}

/// Attaches the first learn's recalled fallback (`Expr::Recalled` at rung 0) to any `sighting_producer` hole of
/// `body` **only** when `inputs_match_walk(graph, inputs)` holds. Keeps the serialized `route::Route` AST free of
/// unconditional sighting recall so standalone evaluation or changed caller inputs fail closed to `NeedsBrowser`.
pub(crate) fn step_with_sighting_recall<'a>(
    body: &'a route::Step,
    graph: &Graph,
    inputs: &HashMap<String, String>,
) -> std::borrow::Cow<'a, route::Step> {
    if !inputs_match_walk(graph, inputs) {
        return std::borrow::Cow::Borrowed(body);
    }
    let Some(step) = graph.steps.iter().find(|s| step_id(s.exchange) == body.id) else {
        return std::borrow::Cow::Borrowed(body);
    };
    let extras: Vec<(Place, String)> = step
        .page_producers
        .iter()
        .filter_map(|p| {
            let was = p.recalled.as_ref()?;
            is_body_sighting_hole(body, &p.loc).then_some((place_of(&p.loc), was.clone()))
        })
        .collect();
    if extras.is_empty() {
        return std::borrow::Cow::Borrowed(body);
    }
    let mut cloned = body.clone();
    let mut changed = false;
    for (place, was) in extras {
        if let Some(hole) = cloned.holes.iter_mut().find(|h| h.at == place && h.recalled_at().is_none()) {
            hole.ways.push(Way { rung: 0, expr: Expr::Recalled { was } });
            changed = true;
        }
    }
    if changed {
        std::borrow::Cow::Owned(cloned)
    } else {
        std::borrow::Cow::Borrowed(body)
    }
}

/// What the sighting's function makes from this request, at rung 2, or — only when `recall_ok` (all caller inputs
/// match the walk, per `docs/design/complete-call.md` §1) — the first learn's recalled value at rung 0. Returns
/// `None` otherwise so changed inputs fail closed to the browser. The one runner is `slice::call_given`.
pub(crate) fn sighting_value(
    producer: &crate::graph::PageProducer,
    req: &Request,
    env: &crate::generated::Environment,
    recall_ok: bool,
) -> Option<(String, u8)> {
    use crate::graph::Arg;
    let function = producer.function.as_ref()?;
    let built = route::Built { method: req.method.clone(), url: req.url.clone(), headers: req.headers.clone(), body: req.text().map(str::to_string), made: Vec::new(), ways: Vec::new() };
    let args = function
        .args
        .iter()
        .map(|a| match a {
            Arg::Literal { value } => Some(value.clone()),
            Arg::Call { field } => sent_of(*field).map(|part| built.part(&part).unwrap_or_default()),
        })
        .collect::<Option<Vec<_>>>()?;
    if let Some(value) = crate::slice::call_given(&function.module, &function.export, &args, env) {
        return Some((value, 2));
    }
    if recall_ok { producer.recalled.clone().map(|was| (was, 0)) } else { None }
}

/// The holes of the values a step's page makes anew on every call that a function of its own script makes: that
/// function first, then the value the first learn's request carried (recompute, else recall, else the browser:
/// `decide.recompute-recall-browser`).
fn page_made_holes(step: &Step) -> Vec<route::Hole> {
    step.page_producers
        .iter()
        .filter(|p| !step.fields.iter().any(|f| f.loc == p.loc))
        .filter_map(|p| {
            let made = function_way(p.function.as_ref()?)?;
            let mut ways = vec![Way { rung: 2, expr: made }];
            if let Some(was) = &p.recalled {
                ways.push(Way { rung: 0, expr: Expr::Recalled { was: was.clone() } });
            }
            Some(route::Hole { at: place_of(&p.loc), ways, over: false, open: false })
        })
        .collect()
}

/// What makes a value of a route, read off the way its body makes it (`route.value-dag`): the one reader of where a
/// value comes from, for the coverage reading over the kept walks and for the opaque leaves the learn says and the
/// x-ray reads. The order is the cost: a value made of several sources is the dearest of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// A fixed text, the same for every caller and every call.
    Constant,
    /// What the caller writes, or a piece of it, or a fact of their file.
    Input,
    /// A value of the session: a cookie, a stored key.
    Session,
    /// A place in an earlier step's reply.
    Answer,
    /// The clock, or chance.
    Clock,
    /// Standard operations over the request and the session: a digest, a table the site ships, a format.
    Expression,
    /// The value the first learn's request carried, sent again: a value nothing on the route makes anew.
    Recalled,
    /// A function of the page's own script, run for the value.
    Function,
    /// A program written for the value, run in the sandbox.
    Program,
    /// Only the page's own code makes it: the step's request is the page's.
    PageCode,
}

impl Source {
    /// In the coverage reading's words.
    pub fn said(self) -> &'static str {
        match self {
            Source::Constant => "a constant",
            Source::Input => "the caller's input",
            Source::Session => "the session",
            Source::Answer => "an earlier answer",
            Source::Clock => "a fresh clock id",
            Source::Expression => "an expression",
            Source::Recalled => "the walk's value, recalled",
            Source::Function => "the page's function",
            Source::Program => "a program",
            Source::PageCode => "the page's code alone",
        }
    }

    fn of(expr: &Expr, rung: u8) -> Source {
        let dearest = |parts: &mut dyn Iterator<Item = &Expr>| parts.map(|e| Source::of(e, rung)).max().unwrap_or(Source::Constant);
        match expr {
            Expr::Text { .. } => Source::Constant,
            Expr::Nothing { .. } if rung >= 3 => Source::PageCode,
            Expr::Nothing { .. } => Source::Constant,
            Expr::Slot { .. } | Expr::Given { .. } | Expr::File { .. } => Source::Input,
            Expr::Cookie { .. } | Expr::Stored { .. } => Source::Session,
            Expr::Read { .. } | Expr::Pick { .. } => Source::Answer,
            Expr::Fresh { .. } | Expr::Stamp { .. } => Source::Clock,
            Expr::Sent { .. } | Expr::Hash { .. } | Expr::Hmac { .. } | Expr::Solve { .. } | Expr::Lookup { .. } => Source::Expression,
            Expr::Recalled { .. } => Source::Recalled,
            Expr::Function { .. } => Source::Function,
            Expr::Program { .. } | Expr::ProgramReading { .. } => Source::Program,
            Expr::Join { parts, .. } => dearest(&mut parts.iter()),
            Expr::Swap { within, now, .. } => dearest(&mut [within.as_ref(), now.as_ref()].into_iter()),
            Expr::Slice { of, .. } | Expr::Else { of, .. } | Expr::Piece { of, .. } | Expr::Written { of, .. } | Expr::Wrapped { of, .. } | Expr::Unwrapped { of, .. } | Expr::Format { of, .. } => Source::of(of, rung),
        }
    }

    /// What fills a hole: its first way, the one a call tries first. A value seen once with nothing to say what it is
    /// (an open hole) is the walk's own value, recalled.
    pub fn of_hole(hole: &route::Hole) -> Source {
        match hole.ways.first() {
            Some(way) if hole.open && matches!(way.expr, Expr::Text { .. }) => Source::Recalled,
            Some(way) => Source::of(&way.expr, way.rung),
            None => Source::PageCode,
        }
    }
}

/// Every value a graph's steps send, by step and place, and what makes it, read off the body the graph says
/// (`from_graph`): each hole by its first way, and each value the page's code writes that no way of the body makes as
/// the page's code alone.
pub fn sources(graph: &Graph) -> Vec<(usize, Place, Source)> {
    let mut out = Vec::new();
    for (i, step) in graph.steps.iter().enumerate() {
        let said = step_of(graph, step);
        for hole in &said.holes {
            out.push((i, hole.at.clone(), Source::of_hole(hole)));
        }
        for p in &step.page_producers {
            let at = place_of(&p.loc);
            if !said.holes.iter().any(|h| h.at == at) {
                out.push((i, at, Source::PageCode));
            }
        }
    }
    out
}

/// The values of a graph nothing on its route makes anew (`route.value-dag`): only the page's own code makes them, or
/// the walk shows them made anew on every call and the route only ever recalls the first learn's. Each is
/// `(step, place, why)`. Read off [`sources`], so the coverage reading and the learn's own line say one thing.
pub fn opaque_leaves(graph: &Graph, trace: &crate::trace::Trace) -> Vec<(usize, String, &'static str)> {
    let place = |at: &Place| match loc_of(at) {
        Loc::Header(h) => format!("header:{}", h.to_ascii_lowercase()),
        Loc::Query(k) => format!("query:{k}"),
        Loc::Json(p) => format!("body:{p}"),
        other => format!("{other:?}").to_ascii_lowercase(),
    };
    sources(graph)
        .into_iter()
        .filter_map(|(i, at, source)| match source {
            Source::PageCode => Some((i, place(&at), "only the page's own code makes it")),
            Source::Recalled if matches!(&at, Place::Header(h) if crate::graph::made_per_call(trace, h)) => Some((i, place(&at), "made anew on every call, only ever recalled")),
            _ => None,
        })
        .collect()
}

/// One step of a graph as a step of a body.
pub fn step_of(graph: &Graph, step: &Step) -> route::Step {
    let made_by_the_page = page_made_holes(step);
    // The page's own request is the step's only while some value of it has no way of the body's: a step whose every
    // page-made value a function of the page's makes is the body's to build.
    let the_pages = step.is_page_signed()
        && (step.page_producers.is_empty()
            || made_by_the_page.len() < step.page_producers.len()
            || step.fields.iter().any(|f| matches!(f.class, Class::Script { .. } | Class::Computed)));
    let holes = step
        .fields
        .iter()
        .map(|f| {
            let mut open = false;
            let mut ways = ways_of(graph, step, &f.loc, &f.class, &mut open);
            let held: Vec<&Held> = step.held.iter().filter(|h| h.loc == f.loc).collect();
            for way in ways.iter_mut().filter(|w| !w.expr.reads_the_request()) {
                for h in &held {
                    way.expr = held_in(std::mem::replace(&mut way.expr, Expr::Nothing { after: None }), h);
                }
            }
            route::Hole { at: place_of(&f.loc), ways, over: !held.is_empty(), open }
        })
        .chain(made_by_the_page)
        .collect();
    route::Step {
        id: step_id(step.exchange),
        method: step.method.clone(),
        url: step.url.clone(),
        holes,
        body: step.body.as_ref().map(|b| form_of(step, b)),
        expect: step.status,
        // A page is asked for as a page; a call a page's script made goes out from that page.
        script: (!graph.asks_as_a_page(step)).then(|| route::Caller { origin: graph.page_origin.clone() }),
        page: the_pages,
        writes: crate::ledger::writes(step),
        on_load: step.on_load,
        sets_cookie: step.sets_cookie,
        lifetime: step.lifetime,
        shape: step.response_shape.clone(),
    }
}

/// A graph as a body: the same route, in holes and ways.
pub fn from_graph(graph: &Graph, site: &str) -> route::Route {
    let mut slots: Vec<route::Slot> = Vec::new();
    for field in graph.steps.iter().flat_map(|s| &s.fields) {
        if let Class::Input { name, secret, default, .. } = &field.class {
            match slots.iter_mut().find(|s| s.name == *name) {
                Some(slot) => {
                    slot.secret |= *secret;
                    if slot.example.is_none() {
                        slot.example = default.clone();
                    }
                }
                None => slots.push(route::Slot { name: name.clone(), secret: *secret, example: default.clone(), choices: Vec::new() }),
            }
        }
    }
    // A secret's value is the caller's vault's, and is in no body.
    for slot in slots.iter_mut().filter(|s| s.secret) {
        slot.example = None;
    }
    let last = graph.steps.last();
    route::Route {
        v: route::VERSION, tests: Vec::new(), plan: None, meaning: Default::default(),
        site: site.to_string(),
        slots,
        steps: graph.steps.iter().map(|s| step_of(graph, s)).collect(),
        answer: route::Answer { step: last.map(|s| step_id(s.exchange)).unwrap_or_default(), page: last.is_some_and(|s| s.reads_page), decode: None },
    }
}

/// Why a body cannot be said as a graph: where it says what a graph cannot, and what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unsaid {
    /// The step, where it is one step's.
    pub step: Option<String>,
    /// The place in that step, where it is one place's.
    pub at: Option<Place>,
    /// What a graph cannot say: the same words for the same kind of thing, so refusals can be counted by it.
    pub why: &'static str,
    /// What this body says there.
    pub detail: String,
}

impl std::fmt::Display for Unsaid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(step) = &self.step {
            write!(f, "step {step}")?;
            if let Some(at) = &self.at {
                write!(f, ", {at}")?;
            }
            write!(f, ": ")?;
        }
        write!(f, "{}", self.why)?;
        if !self.detail.is_empty() {
            write!(f, " ({})", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for Unsaid {}

pub(crate) fn loc_of(place: &Place) -> Loc {
    match place {
        Place::Path(i) => Loc::Path(*i),
        Place::Query(k) => Loc::Query(k.clone()),
        Place::Header(k) => Loc::Header(k.clone()),
        Place::Cookie(k) => Loc::Cookie(k.clone()),
        Place::Json(p) => Loc::Json(p.clone()),
        Place::Form(k) => Loc::Form(k.clone()),
        Place::Part(n, p) => Loc::Part(n.clone(), p.clone()),
        Place::Url => Loc::Url,
    }
}

fn how_back(how: route::How) -> Written {
    match how {
        route::How::Plain => Written::Plain,
        route::How::Json => Written::Json,
        route::How::Percent => Written::Percent,
        route::How::Plus => Written::Plus,
        route::How::Upper => Written::Upper,
        route::How::Lower => Written::Lower,
        route::How::Dashed => Written::Dashed,
    }
}

fn wrap_back(wrap: route::Wrap) -> Wrap {
    match wrap {
        route::Wrap::Base64 => Wrap::Base64,
        route::Wrap::Base64NoPad => Wrap::Base64NoPad,
        route::Wrap::Base64Url => Wrap::Base64Url,
        route::Wrap::Base64UrlNoPad => Wrap::Base64UrlNoPad,
    }
}

/// A digest over parts of the request and the session as the recipe it is ([`recipe_expr`] the other way). None
/// for an expression no recipe's part means.
fn recipe_of(algo: route::Algo, of: &Expr) -> Option<Recipe> {
    let Expr::Join { parts, with } = of else { return None };
    let part = |e: &Expr| -> Option<Part> {
        Some(match e {
            Expr::Sent { part: route::Sent::Path } => Part::Path,
            Expr::Sent { part: route::Sent::Method } => Part::Method,
            Expr::Sent { part: route::Sent::Body } => Part::Body,
            Expr::Sent { part: route::Sent::Cookie(name) } => Part::Cookie { name: name.clone() },
            Expr::Sent { part: route::Sent::Query(key) } => Part::Query { key: key.clone() },
            Expr::Sent { part: route::Sent::Header(name) } => Part::Header { name: name.clone() },
            Expr::Text { is } => Part::Constant { value: is.clone() },
            Expr::Stamp { form } => Part::Fresh { template: form.clone() },
            Expr::Piece { of, split, index } => match of.as_ref() {
                Expr::Sent { part: route::Sent::Cookie(name) } => Part::CookiePiece { name: name.clone(), separator: split.clone(), index: *index },
                _ => return None,
            },
            _ => return None,
        })
    };
    let algo = match algo {
        route::Algo::Md5 => Algo::Md5,
        route::Algo::Sha1 => Algo::Sha1,
        route::Algo::Sha256 => Algo::Sha256,
    };
    Some(Recipe { algo, separator: with.clone(), parts: parts.iter().map(part).collect::<Option<_>>()? })
}

/// A world that knows only what a body says by itself: what the walk sent for each slot (`or`), or a mark in its
/// place when `marked`. It is how a value the walk sent is read back out of a way, and where the caller's word sits
/// in it.
struct Walked {
    marked: bool,
}

/// The mark that stands for slot `name`'s value: no text a walk sends holds it.
fn mark(name: &str) -> String {
    format!("\u{e000}{name}\u{e001}")
}

impl route::World for Walked {
    fn slot(&self, name: &str) -> Option<String> {
        self.marked.then(|| mark(name))
    }
    fn cookie(&self, _: &str) -> Option<String> {
        None
    }
    fn read(&self, _: &str, _: &route::At) -> Option<String> {
        None
    }
    fn answered(&self, _: &str) -> bool {
        false
    }
    fn fresh(&mut self, id: &str, _: route::Clock) -> String {
        id.to_string()
    }
    fn now_ms(&self) -> u64 {
        0
    }
    fn digits(&mut self, n: usize) -> String {
        "0".repeat(n)
    }
    fn file(&self, _: &str, _: route::FileFact) -> Result<String, String> {
        Err("no file".into())
    }
    fn same_site(&self, a: &str, b: &str) -> bool {
        a == b
    }
}

fn walked_value(expr: &Expr, marked: bool) -> Option<String> {
    match expr.eval(&mut route::expr::Cx { world: &mut Walked { marked }, host: None, sent: None }) {
        Ok(route::Outcome::Is(v)) => Some(v),
        _ => None,
    }
}

/// The caller's words a way holds inside a longer value of the walk's, as a graph holds them ([`Held`]): a value
/// the caller's word is written into a certain way, a join of fixed text around one or more of their words, either
/// encoded again. None for a way of any other shape. The walk's whole value comes back beside them: a graph sends it,
/// with each word swapped for what the caller gives now.
fn held_way(loc: &Loc, expr: &Expr) -> Option<Result<(String, Vec<Held>), &'static str>> {
    // The caller's words, each with how it is written and what the walk sent.
    fn leaves(e: &Expr, out: &mut Vec<(String, route::How, Option<String>, bool)>) -> bool {
        match e {
            Expr::Slot { name, or, optional } => {
                out.push((name.clone(), route::How::Plain, or.clone(), *optional));
                true
            }
            Expr::Written { of, how } => match of.as_ref() {
                Expr::Slot { name, or, optional } => {
                    out.push((name.clone(), *how, or.clone(), *optional));
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }
    let (inner, inside) = match expr {
        Expr::Wrapped { of, how } => (of.as_ref(), Some(*how)),
        e => (e, None),
    };
    let mut words = Vec::new();
    match inner {
        Expr::Join { parts, .. } => {
            for p in parts {
                if !matches!(p, Expr::Text { .. }) && !leaves(p, &mut words) {
                    return None;
                }
            }
        }
        // A word written another way is the walk's value with the word swapped: plain, it is a slot (an input).
        Expr::Written { how, .. } if *how != route::How::Plain || inside.is_some() => {
            leaves(inner, &mut words);
        }
        Expr::Slot { .. } if inside.is_some() => {
            leaves(inner, &mut words);
        }
        _ => return None,
    }
    if words.is_empty() {
        return None;
    }
    if words.iter().any(|(_, _, _, optional)| *optional) {
        return Some(Err("a word the caller may leave out of a longer value is sent with the walk's word by a graph"));
    }
    if words.iter().any(|(_, _, or, _)| or.is_none()) {
        return Some(Err("a longer value with no word of the walk's in it cannot be held by a graph"));
    }
    let Some(walked) = walked_value(expr, false) else { return Some(Err("the walk's value cannot be read back out of the way")) };
    let mut held: Vec<Held> = Vec::new();
    for (name, how, or, _) in &words {
        let h = Held { loc: loc.clone(), input: name.clone(), sits: how.write(or.as_deref().unwrap_or_default()), written: how_back(*how), inside: inside.map(wrap_back) };
        if !held.contains(&h) {
            held.push(h);
        }
    }
    // Where a graph puts each word is where the word as the walk wrote it stands in the walk's value. Each word is
    // put in as a mark, in the graph's order, and the value that comes out must be the one the way makes with the
    // marks: else the walk's word stands somewhere else too, and the caller's would go there as well.
    let text = match inside {
        Some(wrap) => match wrap.open(&walked) {
            Some(text) => text,
            None => return Some(Err("the walk's value is not the text the way encodes")),
        },
        None => walked.clone(),
    };
    let swapped = held.iter().fold(text, |v, h| crate::graph::swapped(&v, &h.sits, &h.written.write(&mark(&h.input))));
    if walked_value(inner, true).as_deref() != Some(swapped.as_str()) {
        return Some(Err("the caller's word, as the walk wrote it, stands elsewhere in the value too, and a graph would put the new word there as well"));
    }
    Some(Ok((walked, held)))
}

/// The walk's value, the id and its clock, where `parts` are fixed texts and one made-up id, which may stand in them
/// more than once. None for anything else: two ids, or a part that is neither.
/// A session cookie written into fixed text, as `from_graph` says a graph's `CookieIn`: the template and the cookie,
/// one cookie to a value.
fn cookie_in_text(parts: &[Expr]) -> Option<(String, String)> {
    let mut name: Option<&str> = None;
    let mut template = String::new();
    for part in parts {
        match part {
            Expr::Text { is } if !is.contains(crate::graph::COOKIE_IN) => template.push_str(is),
            Expr::Else { of, or } if or.is_empty() => match of.as_ref() {
                Expr::Cookie { name: n, here: false } if name.is_none_or(|had| had == n) => {
                    name = Some(n);
                    template.push_str(crate::graph::COOKIE_IN);
                }
                _ => return None,
            },
            _ => return None,
        }
    }
    Some((template, name?.to_string()))
}

fn fresh_in_text(parts: &[Expr]) -> Option<(String, String, crate::fresh::Clock)> {
    let mut found: Option<(&str, route::Clock)> = None;
    let mut value = String::new();
    for part in parts {
        match part {
            Expr::Text { is } => value.push_str(is),
            Expr::Fresh { id, clock } => {
                match found {
                    Some((had, _)) if had != id => return None,
                    _ => found = Some((id.as_str(), *clock)),
                }
                value.push_str(id);
            }
            _ => return None,
        }
    }
    let (id, clock) = found?;
    let clock = match clock {
        route::Clock::Millis => crate::fresh::Clock::Millis,
        route::Clock::Seconds => crate::fresh::Clock::Seconds,
        route::Clock::Random => crate::fresh::Clock::Random,
    };
    Some((value, id.to_string(), clock))
}

/// The class of a graph's field that fills a hole as `expr` does, and the caller's words it holds. Err: what a graph
/// cannot say.
fn class_of(body: &route::Route, hole: &route::Hole, expr: &Expr) -> Result<(Class, Vec<Held>), (&'static str, String)> {
    let loc = loc_of(&hole.at);
    let secret = |name: &str| body.slots.iter().any(|s| s.name == name && s.secret);
    let origin = |step: &str, at: &route::At, wrap: Option<(String, String)>| -> Result<Class, (&'static str, String)> {
        let exchange = exchange_of(step).ok_or(("a read of a step that is no call of the walk", step.to_string()))?;
        let url = body.step(step).map(|s| s.url.clone()).unwrap_or_default();
        Ok(Class::Derived { origin: crate::provenance::Origin { exchange, url, at: at_back(at), wrap } })
    };
    if let Some(held) = held_way(&loc, expr) {
        let (walked, held) = held.map_err(|why| (why, String::new()))?;
        return Ok((Class::Constant { value: walked, origin: None }, held));
    }
    let class = match expr {
        Expr::Text { is } if hole.open => Class::Unconfirmed { value: is.clone() },
        Expr::Text { is } => Class::Constant { value: is.clone(), origin: None },
        Expr::Slot { name, or, optional } => Class::Input { name: name.clone(), secret: secret(name), default: or.clone(), optional: *optional },
        Expr::Written { of, how: route::How::Plain } if matches!(of.as_ref(), Expr::Slot { .. }) => return class_of(body, hole, of),
        Expr::Given { name } => Class::Input { name: name.clone(), secret: secret(name), default: None, optional: false },
        Expr::Cookie { name, .. } => Class::Minted { name: name.clone() },
        Expr::Read { step, at } => origin(step, at, None)?,
        // A made-up id inside a longer value, as `from_graph` says a graph's fresh id: fixed text around one id, read
        // anew for each call wherever it stood. Said back as that fresh id, the walk's value with the id in place.
        Expr::Join { parts, with } if with.is_empty() && cookie_in_text(parts).is_some() => {
            let (template, name) = cookie_in_text(parts).expect("matched just above");
            Class::CookieIn { template, name }
        }
        Expr::Join { parts, with } if with.is_empty() && fresh_in_text(parts).is_some() => {
            let (value, id, clock) = fresh_in_text(parts).expect("matched just above");
            Class::Fresh { value, id, clock }
        }
        Expr::Join { parts, with } if with.is_empty() && matches!(parts.as_slice(), [Expr::Text { .. }, Expr::Read { .. }, Expr::Text { .. }]) => {
            let [Expr::Text { is: before }, Expr::Read { step, at }, Expr::Text { is: after }] = parts.as_slice() else { unreachable!() };
            origin(step, at, Some((before.clone(), after.clone())))?
        }
        Expr::Slice { of, from, len } => match of.as_ref() {
            Expr::Given { name } => Class::Piece { input: name.clone(), from: *from, len: *len },
            _ => return Err(("a piece of anything but the caller's value is no class of a graph's", String::new())),
        },
        Expr::Stamp { form } => {
            // A reading of the clock is a graph's fresh id: the walk's value with the id where the reading stood,
            // read anew on every call. One clock to a value, and no chance in it.
            let clocks: Vec<(&str, crate::fresh::Clock)> = [("{ms}", crate::fresh::Clock::Millis), ("{s}", crate::fresh::Clock::Seconds)].into_iter().filter(|(token, _)| form.contains(token)).collect();
            let rest = clocks.iter().fold(form.clone(), |f, (token, _)| f.replace(token, ""));
            match clocks.as_slice() {
                [(token, clock)] if !rest.contains(['{', '}']) => Class::Fresh { value: form.clone(), id: token.to_string(), clock: *clock },
                _ => return Err(("a graph's fresh id is one reading of one clock", form.clone())),
            }
        }
        Expr::Fresh { id, clock } => Class::Fresh {
            value: id.clone(),
            id: id.clone(),
            clock: match clock {
                route::Clock::Millis => crate::fresh::Clock::Millis,
                route::Clock::Seconds => crate::fresh::Clock::Seconds,
                route::Clock::Random => crate::fresh::Clock::Random,
            },
        },
        Expr::Pick { .. } => return Err(("a graph has no class for a value picked from a list in an earlier reply", String::new())),
        Expr::Hash { algo, of } => Class::Recipe { recipe: recipe_of(*algo, of).ok_or(("a digest over what no recipe's part means", format!("{of:?}")))? },
        Expr::Program { source, evidence } => match evidence.clone().and_then(|e| serde_json::from_value(e).ok()) {
            Some(evidence) => Class::Generated { program: source.clone(), evidence },
            None => return Err(("a program with no evidence of how it was made", String::new())),
        },
        Expr::File { slot, fact } => Class::File {
            name: slot.clone(),
            of: match fact {
                route::FileFact::Size => crate::upload::FileFact::Size,
                route::FileFact::Name => crate::upload::FileFact::Name,
            },
        },
        Expr::Swap { .. } => {
            // A graph's own held word, said as a body (`held_in`), said back.
            let mut held = Vec::new();
            let mut at = expr;
            while let Expr::Swap { within, was, now, inside } = at {
                let Expr::Written { of, how } = now.as_ref() else { return Err(("a swap of anything but the caller's value written some way", String::new())) };
                let Expr::Given { name } = of.as_ref() else { return Err(("a swap of anything but the caller's value written some way", String::new())) };
                held.insert(0, Held { loc: loc.clone(), input: name.clone(), sits: was.clone(), written: how_back(*how), inside: inside.map(wrap_back) });
                at = within;
            }
            let (class, inner) = class_of(body, hole, at)?;
            if !inner.is_empty() || !matches!(class, Class::Constant { .. } | Class::Unconfirmed { .. } | Class::Derived { .. } | Class::Input { .. }) {
                return Err(("a swap into a value no graph holds a word in", String::new()));
            }
            return Ok((class, held));
        }
        other => return Err(("no class of a graph's field fills a place this way", format!("{other:?}").split([' ', '{']).next().unwrap_or_default().to_string())),
    };
    Ok((class, Vec::new()))
}

/// A body's step as a graph's step, and whether each of its holes fills as the graph's own field does by its very
/// ways (`step_of`), or only by what they come to (a word held in a longer value; a reading of the clock).
fn graph_step(body: &route::Route, step: &route::Step) -> Result<(Step, Vec<bool>), Unsaid> {
    let here = |at: Option<&Place>, why: &'static str, detail: String| Unsaid { step: Some(step.id.clone()), at: at.cloned(), why, detail };
    let exchange = exchange_of(&step.id).ok_or_else(|| here(None, "a graph's step is a call of the walk, named by its place there", step.id.clone()))?;
    if step.page {
        return Err(here(None, "the page's own code makes this step, and a graph made from a body carries no page", String::new()));
    }
    let mut fields: Vec<Field> = Vec::new();
    let mut held: Vec<Held> = Vec::new();
    let mut by_its_ways: Vec<bool> = Vec::new();
    let mut fallbacks: Vec<(Loc, String)> = Vec::new();
    for hole in &step.holes {
        let (class, h) = match hole.ways.as_slice() {
            [] => return Err(here(Some(&hole.at), "a hole with no way to fill it", String::new())),
            // A read with the fallback a graph applies by itself is that read: the fallback is checked against the
            // graph's own below.
            [first, ..] => class_of(body, hole, &first.expr).map_err(|(why, detail)| here(Some(&hole.at), why, detail))?,
        };
        // The walk's own reading of a value the first way reads, where the body keeps it as its second way: a graph
        // keeps it too (`ways_of`, `replay::realize`), so both learners say one hole alike.
        if matches!(&class, Class::Derived { .. }) {
            if let Some(Expr::Text { is }) = hole.ways.get(1).map(|w| &w.expr) {
                fallbacks.push((loc_of(&hole.at), is.clone()));
            }
        }
        by_its_ways.push(h.is_empty() && !matches!(class, Class::Fresh { .. }));
        fields.push(Field { description: None, loc: loc_of(&hole.at), class });
        held.extend(h);
    }
    let constant = |loc: &Loc| fields.iter().find_map(|f| match &f.class {
        Class::Constant { value, .. } if f.loc == *loc && held.iter().any(|h| h.loc == *loc) => Some(value.clone()),
        _ => None,
    });
    let form = match &step.body {
        None => None,
        Some(route::Form::Json { template, types, .. }) => {
            // A word held in a longer value is the walk's own text in a graph's template, as `graph::build` writes it.
            let (mut template, mut types) = (template.clone(), types.clone());
            for h in &held {
                if let (Loc::Json(pointer), Some(value)) = (&h.loc, constant(&h.loc)) {
                    if let Some(leaf) = template.pointer_mut(pointer) {
                        *leaf = serde_json::Value::String(value);
                    }
                    types.remove(pointer);
                }
            }
            Some(Body::Json { template, types })
        }
        Some(route::Form::Fields { fields: named }) => Some(Body::Form { fields: named.iter().map(|(name, fixed)| (name.clone(), fixed.clone().or_else(|| constant(&Loc::Form(name.clone()))))).collect() }),
        Some(route::Form::Multipart { boundary, parts }) => {
            if held.iter().any(|h| matches!(h.loc, Loc::Part(..))) {
                return Err(here(None, "a graph holds no caller's word in a part of a multipart body", String::new()));
            }
            Some(Body::Multipart {
                boundary: boundary.clone(),
                parts: parts.iter().map(|p| crate::graph::PartTemplate { name: p.name.clone(), filename: p.filename.clone(), content_type: p.content_type.clone(), text: p.text.clone(), json: p.json.clone(), types: p.types.clone() }).collect(),
            })
        }
        Some(route::Form::Upload { slot, protocol, content_type }) => Some(Body::Upload {
            input: slot.clone(),
            protocol: serde_json::from_value(protocol.clone()).map_err(|e| here(None, "an upload whose way of sending a graph does not read", e.to_string()))?,
            content_type: content_type.clone(),
        }),
        Some(route::Form::Other) => Some(Body::Other),
        Some(route::Form::Wire { .. }) => return Err(here(None, "a graph holds no binary body's fields", String::new())),
    };
    // The address as `graph::build` writes it: the path's made pieces as holes, and the query's values in their order,
    // each one made for the call as a hole of its key.
    fn enc(s: &str) -> String {
        url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
    }
    let query: Vec<String> = fields
        .iter()
        .filter_map(|f| match (&f.loc, &f.class) {
            (Loc::Query(k), Class::Constant { value, .. } | Class::Unconfirmed { value }) => Some(format!("{}={}", enc(k), enc(value))),
            (Loc::Query(k), _) => Some(format!("{}={{{k}}}", enc(k))),
            _ => None,
        })
        .collect();
    let url = address_of(step, &query);
    let is_answer = step.id == body.answer.step;
    let graph_step = Step {
        exchange,
        method: step.method.clone(),
        status: step.expect,
        url,
        fields,
        body: form,
        response_shape: step.shape.clone(),
        needs_browser: false,
        page_signed: false,
        page_producers: Vec::new(),
        sets_cookie: step.sets_cookie,
        on_load: step.on_load,
        foreign: false,
        held,
        reads_page: is_answer && body.answer.page,
        fallbacks,
        lifetime: step.lifetime,
    };
    Ok((graph_step, by_its_ways))
}

/// A body's step's address as a graph holds it: the address the body holds, with the query a graph writes from the
/// step's holes (`query`, each `key=value` or `key={key}`). A body said from a graph keeps the graph's address, its
/// query in it (the filler reads only the path of it), and that is the address as a graph holds it already.
fn address_of(step: &route::Step, query: &[String]) -> String {
    if query.is_empty() || step.url.contains('?') {
        step.url.clone()
    } else {
        format!("{}?{}", step.url, query.join("&"))
    }
}

/// The page a script's call goes out from: the one it names, or its own origin.
fn goes_out_from(caller: &route::Caller, step: &route::Step) -> String {
    caller.origin.clone().unwrap_or_else(|| url::Url::parse(&step.url.replace('{', "%7B").replace('}', "%7D")).map(|u| u.origin().ascii_serialization()).unwrap_or_default())
}

/// A body as a graph the node's caller runs (`replay`), saying each hole's way as the class of field that means the
/// same: a fixed text, a slot, a cookie, a read, a piece of the caller's value, a word held in a longer value, a
/// reading of the clock, a recipe, a program, a fact about a file. Where the body says something a graph cannot (a
/// way no class means, a word a graph would put in more places than the body, a read a graph would fall back from
/// where the body stops, a page asked for as a script's call or the other way, a step one says writes and the
/// other does not), nothing is written and the place and the reason are said. Nothing is made close.
///
/// What a graph keeps and a body does not (the scripts of a page, what the walk's answers set) is left out: no step
/// of a body learned by example needs the page or was sent by itself as it loaded.
pub fn to_graph(body: &route::Route) -> Result<Graph, Unsaid> {
    let whole = |why: &'static str, detail: String| Unsaid { step: None, at: None, why, detail };
    if let Some(why) = body.refused() {
        return Err(whole("the body is refused", why));
    }
    if body.answer.decode.is_some() {
        return Err(whole("the site's own code unpacks the reply, and a graph has no decoder for an answer", String::new()));
    }
    let Some(last) = body.steps.last() else { return Err(whole("a body with no step", String::new())) };
    if last.id != body.answer.step {
        return Err(whole("a graph's answer is its last step", format!("the answer is {}, the last step {}", body.answer.step, last.id)));
    }
    // A graph's scripts' calls all go out from one page. A call that names none goes out from its own origin.
    let page_origin = if body.steps.iter().filter_map(|s| s.script.as_ref()).all(|c| c.origin.is_none()) {
        None
    } else {
        let mut pages: Vec<String> = body.steps.iter().filter_map(|s| s.script.as_ref().map(|c| goes_out_from(c, s))).collect();
        pages.dedup();
        match pages.as_slice() {
            [one] => Some(one.clone()),
            more => return Err(whole("a graph's scripts' calls go out from one page, and this body's from more", format!("{more:?}"))),
        }
    };
    let mut graph = Graph { page_origin, ..Graph::default() };
    let mut ways: Vec<Vec<bool>> = Vec::new();
    for step in &body.steps {
        let (s, w) = graph_step(body, step)?;
        graph.steps.push(s);
        ways.push(w);
    }
    graph.provisional = graph.steps.iter().flat_map(|s| &s.fields).any(|f| matches!(f.class, Class::Unconfirmed { .. }));
    // A step the body asks for as a page, whose reply holds JSON and is not the answer read as a page, is a page the
    // browser went to, answered by the state it embeds: the graph says so, and asks it as a page.
    graph.visited = body.steps.iter().filter(|s| s.script.is_none() && s.shape.is_some() && !(s.id == body.answer.step && body.answer.page)).filter_map(|s| exchange_of(&s.id)).collect();
    // Held to the graph's own reading of itself: the body its steps say (`step_of`) is this body, step for step, but
    // where a hole fills by what its way comes to and not by the way itself.
    for ((step, theirs), by_its_ways) in body.steps.iter().zip(&graph.steps).zip(&ways) {
        let said = step_of(&graph, theirs);
        let here = |at: Option<&Place>, why: &'static str, detail: String| Unsaid { step: Some(step.id.clone()), at: at.cloned(), why, detail };
        if said.script.is_some() != step.script.is_some() {
            return Err(match step.script {
                Some(_) => here(None, "a graph asks a step whose reply holds no JSON for as a page, and this body asks it as a script's call", String::new()),
                None => here(None, "a graph asks a step whose reply holds JSON for as a script's call unless that page is the answer read as a page, and this body asks it as a page", String::new()),
            });
        }
        if let (Some(theirs), Some(ours)) = (&said.script, &step.script) {
            if goes_out_from(theirs, &said) != goes_out_from(ours, step) {
                return Err(here(None, "a graph's step goes out from another page than the body's", format!("{:?} against {:?}", theirs.origin, ours.origin)));
            }
        }
        if said.writes != step.writes {
            return Err(here(None, "the ledger's rule says of the graph's step another thing than the body says of its own", format!("the body says {} it writes, the graph {}", step.writes, said.writes)));
        }
        for ((hole, theirs), by_its_ways) in step.holes.iter().zip(&said.holes).zip(by_its_ways) {
            if *by_its_ways && (hole.ways != theirs.ways || hole.open != theirs.open || hole.over != theirs.over) {
                return Err(here(Some(&hole.at), "a graph's field fills this place another way than the body does", format!("{:?}", theirs.ways.iter().map(|w| &w.expr).collect::<Vec<_>>())));
            }
            if !*by_its_ways && hole.ways.len() != 1 {
                return Err(here(Some(&hole.at), "a graph holds a word in a longer value, or reads the clock, in one way only", String::new()));
            }
        }
        if let (Some(route::Form::Json { follows: ours, .. }), Some(route::Form::Json { follows: theirs, .. })) = (&step.body, &said.body) {
            if ours != theirs {
                return Err(here(None, "the lists a graph cuts short where a reply's list is shorter are not the body's", format!("{theirs:?} against {ours:?}")));
            }
        }
    }
    Ok(graph)
}

/// Whether a graph says `hole` of `step` as the body does, read as [`to_graph`] reads a hole: a class of a graph's
/// field means its first way, and the graph's own reading of that field (`step_of`) gives the hole's ways back, or,
/// for a word held in a longer value or a reading of the clock, fills it in one way by what that way comes to. Only
/// the hole is asked: whether its step is a page's, or keeps its reply a while, is the step's.
pub fn a_graph_says(body: &route::Route, step: &route::Step, hole: &route::Hole) -> bool {
    let mut alone = step.clone();
    alone.holes = vec![hole.clone()];
    alone.page = false;
    alone.lifetime = None;
    let Ok((said, by_its_ways)) = graph_step(body, &alone) else { return false };
    let graph = Graph { steps: vec![said], ..Graph::default() };
    let back = step_of(&graph, &graph.steps[0]);
    let Some(theirs) = back.holes.iter().find(|h| h.at == hole.at) else { return false };
    match by_its_ways.first() {
        Some(true) => hole.ways == theirs.ways && hole.open == theirs.open && hole.over == theirs.over,
        Some(false) => hole.ways.len() == 1,
        None => false,
    }
}

/// Each slot `body` asks, whether it is secret, and the value the walk gave it where a way says it (a slot's
/// fallback): what a route that keeps the body offers its callers.
pub fn asked_as_walked(body: &route::Route) -> Vec<(String, bool, Option<String>)> {
    let ways: Vec<&Expr> = body.steps.iter().flat_map(|s| &s.holes).flat_map(|h| &h.ways).flat_map(|w| w.expr.all()).collect();
    body.asked()
        .into_iter()
        .map(|name| {
            let secret = body.slots.iter().any(|s| s.name == name && s.secret);
            let walked = ways.iter().find_map(|e| match e {
                Expr::Slot { name: n, or: Some(was), .. } if n == name => Some(was.clone()),
                _ => None,
            });
            (name.to_string(), secret, walked)
        })
        .collect()
}

/// What runs where a route keeps the body it was learned as beside its graph: the graph, said as a body, with the
/// stored body's holes a graph cannot say laid over it ([`overlay`]).
#[derive(Clone, Debug)]
pub struct Overlaid {
    pub body: route::Route,
    /// The holes laid over the graph's, by step and place.
    pub laid: Vec<(String, Place)>,
    /// The stored body's holes a graph cannot say that had nowhere to go, and why.
    pub dropped: Vec<String>,
}

/// Whether two steps are the same call: the same method, and the same address, piece for piece, but where either makes
/// a piece for each call.
fn the_same_call(a: &route::Step, b: &route::Step) -> bool {
    let pieces = |url: &str| url.split('?').next().unwrap_or_default().split('/').map(String::from).collect::<Vec<_>>();
    let made = |piece: &str| piece.starts_with("{path[");
    let (ours, theirs) = (pieces(&a.url), pieces(&b.url));
    a.method.eq_ignore_ascii_case(&b.method) && ours.len() == theirs.len() && ours.iter().zip(&theirs).all(|(p, q)| p == q || made(p) || made(q))
}

/// The body a call runs, from the route's graph as it stands and the body it was learned as (`stored`).
///
/// The graph carries every pass the node makes after a learn (a page input for reading on, a shorter chain, a header
/// moved to the jar, a word the site hears inside a longer value), and other passes are added all the time; a body
/// written before them knows none of them. So the graph is what runs, said as a body ([`from_graph`]), and the stored
/// body says only what a graph cannot: each of its holes that a graph does not say ([`a_graph_says`]) takes the place
/// of the graph's hole at the same place of the same step, the step that is the same call (the learners number a
/// walk's calls each its own way), reading what it reads from the graph's steps. Every other hole, every step, the slots and the answer are
/// the graph's. A hole whose step the graph no longer has, whose place the graph's step no longer sends, or that reads
/// a step the graph no longer has, is dropped and said. A step the graph reads as the page's to make only for values
/// it could not say, all of which the body says, is the body's to make. With no stored body, or none of its holes
/// laid, the body is the graph's own, which runs as the graph does.
pub fn overlay(graph: &Graph, stored: Option<&route::Route>) -> Overlaid {
    let mut body = from_graph(graph, stored.map_or("", |b| b.site.as_str()));
    let (mut laid, mut dropped) = (Vec::new(), Vec::new());
    let Some(stored) = stored else { return Overlaid { body, laid, dropped } };
    // What the stored body found its values to mean is the body's to keep: its slots' kinds and its answer's records.
    body.meaning = stored.meaning.clone();
    // The site's own code unpacks the reply: the decoder is the body's, not the graph's (a graph has no decoder), so
    // it is carried onto the rebuilt body and is a reason the body runs (`with_body`), whatever its request holes are.
    body.answer.decode = stored.answer.decode.clone();
    // Each stored step is the graph's step that is the same call: the two learners number one walk's calls otherwise
    // (the classifier counts only the calls it keeps), so a step is known by what it asks, in the walk's order.
    let mut taken: Vec<usize> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    for step in &stored.steps {
        if let Some(n) = (0..body.steps.len()).find(|n| !taken.contains(n) && the_same_call(step, &body.steps[*n])) {
            taken.push(n);
            names.insert(step.id.clone(), body.steps[n].id.clone());
        }
    }
    // A binary body the graph's step cannot open (its body is opaque to a graph) is the stored step's own: its form,
    // and each hole in its fields, which the graph's step has no place for, are taken whole.
    for step in &stored.steps {
        let (Some(route::Form::Wire { .. }), Some(id)) = (&step.body, names.get(&step.id)) else { continue };
        let Some(theirs) = body.steps.iter_mut().find(|s| s.id == *id).filter(|s| matches!(s.body, Some(route::Form::Other))) else { continue };
        theirs.body = step.body.clone();
        for hole in step.holes.iter().filter(|h| matches!(h.at, Place::Json(_)) && h.ways.iter().all(|w| w.expr.reads().is_empty())) {
            if !theirs.holes.iter().any(|h| h.at == hole.at) {
                theirs.holes.push(hole.clone());
                laid.push((id.clone(), hole.at.clone()));
            }
        }
    }
    for step in &stored.steps {
        for hole in step.holes.iter().filter(|h| !a_graph_says(stored, step, h)) {
            let Some(id) = names.get(&step.id) else {
                dropped.push(format!("step {}, {}: the graph has no such call", step.id, hole.at));
                continue;
            };
            if let Some(gone) = hole.ways.iter().flat_map(|w| w.expr.reads()).find(|read| !names.contains_key(*read)) {
                dropped.push(format!("step {}, {}: it reads step {gone}, which the graph has no longer", step.id, hole.at));
                continue;
            }
            let renamed = route::Hole { ways: hole.ways.iter().map(|w| Way { rung: w.rung, expr: w.expr.with_steps_renamed(&|read| names[read].clone()) }).collect(), ..hole.clone() };
            let theirs = body.steps.iter_mut().find(|s| s.id == *id).expect("a named step is the graph's");
            match theirs.holes.iter_mut().find(|h| h.at == hole.at) {
                Some(at) => {
                    *at = renamed;
                    laid.push((id.clone(), hole.at.clone()));
                }
                None => dropped.push(format!("step {}, {}: the graph's step sends nothing there", step.id, hole.at)),
            }
        }
    }
    // A step the graph says the page makes only for values the body now says is not the page's to make: the graph read
    // those values as made by the page's code because it could not say them, and the body does. One the walk saw the
    // page make whole, or that needs the browser for anything else, still is.
    for step in &graph.steps {
        let id = step_id(step.exchange);
        let laid_here = |loc: &Loc| laid.iter().any(|(at, place)| *at == id && *place == place_of(loc));
        if !laid.iter().any(|(at, _)| *at == id) {
            continue;
        }
        let made: Vec<&Loc> = step.fields.iter().filter(|f| matches!(f.class, Class::Script { .. } | Class::Computed)).map(|f| &f.loc).chain(step.page_producers.iter().map(|p| &p.loc)).collect();
        let still = step.page_signed || (made.is_empty() && step.needs_browser) || made.iter().any(|loc| !laid_here(loc));
        if let Some(ours) = body.steps.iter_mut().find(|s| s.id == id) {
            ours.page = still;
        }
    }
    // A slot a laid hole asks that the graph does not, as the stored body has it.
    let asked: Vec<String> = laid.iter().filter_map(|(id, at)| body.step(id).and_then(|s| s.holes.iter().find(|h| h.at == *at))).flat_map(|h| h.ways.iter().flat_map(|w| w.expr.slots())).map(String::from).collect();
    for name in asked {
        if !body.slots.iter().any(|s| s.name == name) {
            body.slots.push(stored.slots.iter().find(|s| s.name == name).cloned().unwrap_or(route::Slot { name, secret: false, example: None, choices: Vec::new() }));
        }
    }
    Overlaid { body, laid, dropped }
}

/// The graph the node's caller runs a body by, where the body builds every request itself (`replay::replay_body`):
/// what the caller's loop reads of a step besides its request, and nothing more. It never refuses: a body a graph
/// cannot say (a value written one way after another, a value picked from a list) has a skeleton all the same.
///
/// Per step: the exchange its id names (a step named otherwise takes the next free one), its method, its address with
/// the query's fixed values written in as `graph::build` writes them (each other value a hole of its key), the status
/// it was learned with, the shape of its reply, whether the page sent it as it loaded and whether its answer set a
/// cookie, whether the page's own code makes it, whether it is a page the browser went to or the answer read as a
/// page, its body's template, and whether it writes, as the body says. Per hole, fields at its place saying what the
/// loop reads off a field: each earlier step a way reads, and where; each caller's value it takes, by name, whether
/// secret, and what the walk sent; a file's fact; a fresh id; a value the jar holds, by name (the client's runner
/// tells the jar's tokens from its cookies by it); the text the step sends as its own, which the ledger's rule reads.
/// Anything else is a constant with no value in it. What the node keeps beside a body is set on it by
/// [`skeleton_beside`].
pub fn skeleton(body: &route::Route) -> Graph {
    // Each step's exchange: the one its id names, or the next free one.
    let mut next = body.steps.iter().filter_map(|s| exchange_of(&s.id)).max().map_or(0, |m| m + 1);
    let mut number: HashMap<&str, usize> = HashMap::new();
    for s in &body.steps {
        let n = exchange_of(&s.id).unwrap_or_else(|| {
            next += 1;
            next - 1
        });
        number.insert(s.id.as_str(), n);
    }
    let secret = |name: &str| body.slots.iter().any(|s| s.name == name && s.secret);
    let mut graph = Graph::default();
    for step in &body.steps {
        let mut fields: Vec<Field> = Vec::new();
        for hole in &step.holes {
            let loc = loc_of(&hole.at);
            let mut field = |class: Class| {
                let f = Field { description: None, loc: loc.clone(), class };
                if !fields.iter().any(|g| g.loc == f.loc && serde_json::to_value(&g.class).ok() == serde_json::to_value(&f.class).ok()) {
                    fields.push(f);
                }
            };
            let mut said = false;
            for expr in hole.ways.iter().flat_map(|w| w.expr.all()) {
                let origin = |read: &str, at: crate::provenance::At| number.get(read).map(|&exchange| crate::provenance::Origin { exchange, url: body.step(read).map(|s| s.url.clone()).unwrap_or_default(), at, wrap: None });
                let class = match expr {
                    Expr::Read { step: read, at } => origin(read, at_back(at)).map(|origin| Class::Derived { origin }),
                    Expr::Pick { step: read, list, .. } => origin(read, crate::provenance::At::Json { pointer: list.clone() }).map(|origin| Class::Derived { origin }),
                    Expr::Slot { name, or, optional } => Some(Class::Input { name: name.clone(), secret: secret(name), default: or.clone(), optional: *optional }),
                    Expr::Given { name } => Some(Class::Input { name: name.clone(), secret: secret(name), default: None, optional: false }),
                    Expr::File { slot, fact } => Some(Class::File {
                        name: slot.clone(),
                        of: match fact {
                            route::FileFact::Size => crate::upload::FileFact::Size,
                            route::FileFact::Name => crate::upload::FileFact::Name,
                        },
                    }),
                    // A value the jar holds: the runner tells the jar's tokens from its cookies by these.
                    Expr::Cookie { name, .. } => Some(Class::Minted { name: name.clone() }),
                    Expr::Fresh { id, clock } => Some(Class::Fresh {
                        value: id.clone(),
                        id: id.clone(),
                        clock: match clock {
                            route::Clock::Millis => crate::fresh::Clock::Millis,
                            route::Clock::Seconds => crate::fresh::Clock::Seconds,
                            route::Clock::Random => crate::fresh::Clock::Random,
                        },
                    }),
                    // Request-computed expressions (`Program`, `ProgramReading`, `Sent`, `Function`) are preserved as
                    // `Class::Generated` on the skeleton so `graph::steps_carrying_input` keeps redirect scope guards
                    // intact for forwarded generated/signed credentials during stored-body replay without flipping
                    // `Step::is_page_signed()`.
                    Expr::Program { source, evidence } | Expr::ProgramReading { source, evidence, .. } => {
                        let evidence = evidence
                            .as_ref()
                            .and_then(|e| serde_json::from_value::<crate::generated::Evidence>(e.clone()).ok())
                            .unwrap_or_else(|| crate::generated::Evidence {
                                header: loc.to_string(),
                                sightings: 0,
                                producer: None,
                                proposed_by: String::new(),
                                evidence_hash: String::new(),
                                exact: false,
                                scripts: Vec::new(),
                            });
                        Some(Class::Generated { program: source.clone(), evidence })
                    }
                    Expr::Sent { .. } | Expr::Function { .. } => Some(Class::Generated {
                        program: String::new(),
                        evidence: crate::generated::Evidence {
                            header: loc.to_string(),
                            sightings: 0,
                            producer: None,
                            proposed_by: String::new(),
                            evidence_hash: String::new(),
                            exact: false,
                            scripts: Vec::new(),
                        },
                    }),
                    _ => None,
                };
                if let Some(class) = class {
                    said = true;
                    field(class);
                }
            }
            // The text the step sends as its own: a fixed text, or the walk's value around the caller's words. The
            // caller's value itself, however written or cut, is the caller's, not the step's.
            fn the_callers(e: &Expr) -> bool {
                match e {
                    Expr::Slot { .. } | Expr::Given { .. } => true,
                    Expr::Written { of, .. } | Expr::Slice { of, .. } | Expr::Piece { of, .. } => the_callers(of),
                    _ => false,
                }
            }
            let first = hole.ways.first().map(|w| &w.expr);
            let own = first
                .filter(|e| !the_callers(e) && !e.reads_the_request() && e.reads().is_empty() && !e.all().iter().any(|x| matches!(x, Expr::Stamp { .. } | Expr::Fresh { .. } | Expr::Cookie { .. } | Expr::Stored { .. } | Expr::File { .. })))
                .and_then(|e| walked_value(e, false));
            match own {
                Some(value) if hole.open && matches!(first, Some(Expr::Text { .. })) => field(Class::Unconfirmed { value }),
                Some(value) => field(Class::Constant { value, origin: None }),
                None if !said => field(Class::Constant { value: String::new(), origin: None }),
                None => {}
            }
        }
        let held_text = |loc: &Loc| fields.iter().find_map(|f| match &f.class {
            Class::Constant { value, .. } | Class::Unconfirmed { value } if f.loc == *loc && !value.is_empty() => Some(value.clone()),
            _ => None,
        });
        fn enc(s: &str) -> String {
            url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
        }
        let query: Vec<String> = step
            .holes
            .iter()
            .filter_map(|h| match &h.at {
                Place::Query(k) => Some(match held_text(&Loc::Query(k.clone())) {
                    Some(v) if !fields.iter().any(|f| f.loc == Loc::Query(k.clone()) && !matches!(f.class, Class::Constant { .. } | Class::Unconfirmed { .. })) => format!("{}={}", enc(k), enc(&v)),
                    _ => format!("{}={{{k}}}", enc(k)),
                }),
                _ => None,
            })
            .collect();
        let url = address_of(step, &query);
        let form = step.body.as_ref().map(|form| match form {
            route::Form::Json { template, types, .. } => Body::Json { template: template.clone(), types: types.clone() },
            route::Form::Fields { fields } => Body::Form { fields: fields.clone() },
            route::Form::Multipart { boundary, parts } => Body::Multipart {
                boundary: boundary.clone(),
                parts: parts.iter().map(|p| crate::graph::PartTemplate { name: p.name.clone(), filename: p.filename.clone(), content_type: p.content_type.clone(), text: p.text.clone(), json: p.json.clone(), types: p.types.clone() }).collect(),
            },
            route::Form::Upload { slot, protocol, content_type } => match serde_json::from_value(protocol.clone()) {
                Ok(protocol) => Body::Upload { input: slot.clone(), protocol, content_type: content_type.clone() },
                Err(_) => Body::Other,
            },
            route::Form::Other | route::Form::Wire { .. } => Body::Other,
        });
        let mut skeleton = Step {
            exchange: number[step.id.as_str()],
            method: step.method.clone(),
            status: step.expect,
            url,
            fields,
            body: form,
            response_shape: step.shape.clone(),
            needs_browser: false,
            page_signed: step.page,
            page_producers: Vec::new(),
            sets_cookie: step.sets_cookie,
            on_load: step.on_load,
            foreign: false,
            held: Vec::new(),
            reads_page: step.id == body.answer.step && body.answer.page,
            fallbacks: Vec::new(),
            lifetime: step.lifetime,
        };
        // Whether it writes, as the body says. A step the body says writes, which the ledger's rule would read as one
        // that only asks, is held to its method, as the rule holds a step that is someone else's.
        if step.writes && !crate::ledger::writes(&skeleton) {
            skeleton.foreign = true;
        }
        graph.steps.push(skeleton);
    }
    graph.provisional = body.steps.iter().flat_map(|s| &s.holes).any(|h| h.open);
    graph.page_origin = body.steps.iter().find_map(|s| s.script.as_ref().and_then(|c| c.origin.clone()));
    graph.visited = body.steps.iter().filter(|s| s.script.is_none() && s.shape.is_some() && !(s.id == body.answer.step && body.answer.page)).map(|s| number[s.id.as_str()]).collect();
    graph
}

/// A body's [`skeleton`], with what the node keeps beside a body set on it from the route's stored `graph`: the page
/// the route carries (`page_html`), the door it met, the page a signing bridge boots, the scripts it runs and the
/// answers that page read, and the page its calls go out from. A body never carries any of these (markup can hold a
/// session, and a body may be shared): the node's route record keeps them, as it keeps them on a graph.
pub fn skeleton_beside(body: &route::Route, graph: &Graph) -> Graph {
    let mut skeleton = skeleton(body);
    skeleton.page_html = graph.page_html.clone();
    skeleton.door = graph.door.clone();
    skeleton.page = graph.page.clone();
    skeleton.scripts = graph.scripts.clone();
    skeleton.api = graph.api.clone();
    skeleton.page_origin = graph.page_origin.clone().or(skeleton.page_origin);
    skeleton.joined = graph.joined.iter().copied().filter(|j| skeleton.steps.iter().any(|s| s.exchange == *j)).collect();
    for sk in &mut skeleton.steps {
        let body_step = body.steps.iter().find(|bs| bs.id == step_id(sk.exchange));
        if let Some(orig) = graph.steps.iter().find(|s| s.exchange == sk.exchange) {
            // When a step has a sighting hole, copy the *complete* `page_producers` list so
            // `client::made_by_its_functions` never sees a partial all-function list and skips full page signing.
            // `replay.rs:1368` gates recalling any sighting header on `inputs_match_walk`.
            let has_sighting = body_step.is_some_and(|bs| {
                orig.page_producers.iter().any(|p| is_body_sighting_hole(bs, &p.loc))
            });
            if has_sighting {
                sk.page_producers = orig.page_producers.clone();
            }
            sk.held = orig.held.clone();
        }
    }
    // Read without them (a listing's graph), they are taken back from the same route file when the graph runs.
    skeleton.apart = graph.apart.clone();
    skeleton
}

/// The clock and the chance one step of a call is made with: read once, and handed to every maker of that step's
/// values, the body's filler and the graph's own loops alike, so a digest over a reading of the clock or a run of
/// random digits is the same digest whichever made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// Milliseconds since 1970.
    pub now: u64,
    /// Where the step's random digits start.
    pub seed: u64,
}

static DRAWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Reading {
    /// A reading of the clock now, and a seed of chance no other reading shares.
    pub fn take() -> Reading {
        // A clock a test holds gives the same reading and the same chance each time, so two calls it holds to each
        // other draw alike.
        #[cfg(test)]
        if let Some(now) = crate::fresh::HELD.with(|held| held.get()) {
            return Reading { now: now as u64, seed: now as u64 };
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
        Reading { now: crate::fresh::now_millis() as u64, seed: nanos ^ (std::process::id() as u64) << 32 ^ DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) }
    }

    /// The step's random digits, drawn in turn: every maker that draws the same counts in the same order gets the same
    /// digits.
    pub fn chance(&self) -> impl FnMut(usize) -> String {
        let mut state = self.seed | 1;
        move |n| {
            (0..n)
                .map(|_| {
                    state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    char::from(b'0' + ((state >> 33) % 10) as u8)
                })
                .collect()
        }
    }
}

/// The world of one replay: the caller's values, the transport's session, the replies the call has had so far, and
/// the step's reading of the clock and of chance.
pub struct Replaying<'a, F: Fetch + ?Sized> {
    pub graph: &'a Graph,
    pub inputs: &'a HashMap<String, String>,
    pub fetch: &'a F,
    pub responses: &'a HashMap<usize, Exchange>,
    /// A new reading for each id the walk's page made up, the same in every step of the call.
    pub fresh: &'a HashMap<String, String>,
    pub reading: Reading,
    /// The step's random digits, as `reading` draws them.
    pub chance: Box<dyn FnMut(usize) -> String + 'a>,
}

impl<F: Fetch + ?Sized> route::World for Replaying<'_, F> {
    fn slot(&self, name: &str) -> Option<String> {
        self.inputs.get(name).cloned()
    }

    fn cookie(&self, name: &str) -> Option<String> {
        self.fetch.minted(name)
    }

    fn cookie_for(&self, name: &str, host: Option<&str>) -> Option<String> {
        self.fetch.minted_cookie(name, host)
    }

    fn session_for(&self, name: &str, host: Option<&str>, place: Option<&route::Place>, here: bool) -> Option<String> {
        match place {
            Some(route::Place::Cookie(_)) if here => self.fetch.minted_cookie(name, host),
            Some(route::Place::Cookie(_)) => self.fetch.minted_own_cookie(name, host),
            Some(route::Place::Header(_)) => self.fetch.minted_for(name, host),
            Some(_) => self.fetch.minted_for(name, host),
            None if here => self.fetch.minted_cookie(name, host),
            None => self.fetch.minted_for(name, host),
        }
    }

    fn script_cookie_for(&self, name: &str, host: Option<&str>) -> Option<String> {
        self.fetch.minted_script_cookie(name, host)
    }

    fn read(&self, step: &str, at: &route::At) -> Option<String> {
        let source = self.responses.get(&exchange_of(step)?)?;
        crate::provenance::extract(source, &crate::replay::rekeyed(&at_back(at), self.graph, self.inputs, source.response_body.as_deref()))
    }

    fn list(&self, step: &str, pointer: &str) -> Option<Vec<serde_json::Value>> {
        self.responses.get(&exchange_of(step)?)?.own_json()?.pointer(pointer)?.as_array().cloned()
    }

    fn answered(&self, step: &str) -> bool {
        exchange_of(step).is_some_and(|e| self.responses.contains_key(&e))
    }

    fn fresh(&mut self, id: &str, _clock: route::Clock) -> String {
        self.fresh.get(id).cloned().unwrap_or_else(|| id.to_string())
    }

    fn now_ms(&self) -> u64 {
        self.reading.now
    }

    fn digits(&mut self, n: usize) -> String {
        (self.chance)(n)
    }

    fn file(&self, named: &str, fact: route::FileFact) -> Result<String, String> {
        let opened = crate::files::open_in(named, &self.fetch.file_root())?;
        Ok(match fact {
            route::FileFact::Size => opened.size.to_string(),
            route::FileFact::Name => opened.name,
        })
    }

    fn same_site(&self, a: &str, b: &str) -> bool {
        let site = |origin: &str| url::Url::parse(origin).ok().and_then(|u| u.host_str().map(crate::identity::site_of));
        site(a).is_some() && site(a) == site(b)
    }

    fn program(&mut self, source: &str, sent: &route::Built) -> Option<String> {
        let request = Request { method: sent.method.clone(), url: sent.url.clone(), exchange: 0, headers: sent.headers.clone(), body: sent.body.as_deref().map(unbrowse_route::wire::bytes_of) };
        crate::generated::compute(source, &request, &sent.cookies(), &self.fetch.environment())
    }

    /// The page's own export, run on the page the route carries (`Fetch::environment`), handed what the body made for
    /// it: the one runner of a page's function, as the graph's caller runs it (`slice::call`).
    fn function(&mut self, module: &str, export: &str, args: &[String], _sent: &route::Built) -> Option<String> {
        crate::slice::call_given(module, export, args, &self.fetch.environment())
    }

    fn program_reading(&mut self, source: &str, sent: &route::Built, fed: &[(route::Reach, Option<String>)]) -> Option<String> {
        let request = Request { method: sent.method.clone(), url: sent.url.clone(), exchange: 0, headers: sent.headers.clone(), body: sent.body.as_deref().map(unbrowse_route::wire::bytes_of) };
        // The program sees what its reads were fed and nothing else of the session, as it was held to the walks: the
        // cookies its feeds hand it, the stored keys, the browser's name; the rest of the sandbox's world is the bare one.
        crate::generated::compute_reading(source, &request, &[], &crate::generated::Environment::default(), fed)
    }

    /// A value the page keeps in its storage, as the node holds it at call time: the storage the walk's page left,
    /// kept beside the jar (`Fetch::stored`). The one path for a stored value at call time, whether a place sends it
    /// whole (`Expr::Stored`) or a program of the site's own reads it (a feed of `Expr::ProgramReading`).
    fn stored(&self, area: route::expr::Area, key: &str) -> Option<String> {
        self.fetch.stored(area, key)
    }

    fn stored_for(&self, area: route::expr::Area, key: &str, host: Option<&str>) -> Option<String> {
        self.fetch.stored_for(area, key, host)
    }
}

/// Whether a replay also builds each step's request the other way, and holds the two to each other: in this crate's
/// tests, and wherever `UNBROWSE_FILL_SHADOW` is set.
pub(crate) fn shadowing() -> bool {
    cfg!(test) || std::env::var_os("UNBROWSE_FILL_SHADOW").is_some()
}

/// The request the body made from `graph` builds for `step` on this call, the values made over the request written
/// into it (`route::start`, then `finish`). Where it stops, the request as far as it was built when it stopped, where
/// it got that far.
pub(crate) fn filled<F: Fetch + ?Sized>(
    graph: &Graph,
    step: &Step,
    inputs: &HashMap<String, String>,
    fetch: &F,
    responses: &HashMap<usize, Exchange>,
    fresh: &HashMap<String, String>,
    reading: Reading,
) -> Result<route::Built, (route::Stuck, Option<route::Built>)> {
    filled_from(&step_of(graph, step), graph, inputs, fetch, responses, fresh, reading)
}

/// [`filled`], for a body's own step: the request that step builds on this call, with `graph` the one the call
/// is run by (a body's [`skeleton`], or the graph the step was said from).
pub(crate) fn filled_from<F: Fetch + ?Sized>(
    body: &route::Step,
    graph: &Graph,
    inputs: &HashMap<String, String>,
    fetch: &F,
    responses: &HashMap<usize, Exchange>,
    fresh: &HashMap<String, String>,
    reading: Reading,
) -> Result<route::Built, (route::Stuck, Option<route::Built>)> {
    filled_below(body, graph, inputs, fetch, responses, fresh, reading, &HashMap::new())
}

/// [`filled_from`], with the holes `from` names filled from that way of theirs on: a read the site refused, built again
/// with a value made per call one way down (`route.value-dag`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn filled_below<F: Fetch + ?Sized>(
    body: &route::Step,
    graph: &Graph,
    inputs: &HashMap<String, String>,
    fetch: &F,
    responses: &HashMap<usize, Exchange>,
    fresh: &HashMap<String, String>,
    reading: Reading,
    from: &HashMap<Place, usize>,
) -> Result<route::Built, (route::Stuck, Option<route::Built>)> {
    let effective = step_with_sighting_recall(body, graph, inputs);
    let mut world = Replaying { graph, inputs, fetch, responses, fresh, reading, chance: Box::new(reading.chance()) };
    let draft = route::start_below(&effective, &mut world, &|at| from.get(at).copied().unwrap_or(0)).map_err(|stuck| (stuck, None))?;
    draft.finish_keeping(&mut world).map_err(|(stuck, built)| (stuck, Some(built)))
}

/// The rung a request the filler built was made at (`Built::rung`), as replay counts rungs.
pub(crate) fn rung_of(built: &route::Built) -> crate::rung::Rung {
    use crate::rung::Rung;
    match built.rung() {
        0 => Rung::Walk,
        1 => Rung::Expression,
        2 => Rung::Function,
        3 => Rung::Bundle,
        4 => Rung::Page,
        _ => Rung::Browser,
    }
}

/// What replay says when the body's filler stops at a step (`n`, 1-based): the error replay gives for that case, and
/// whether it is a value the page did not hand over, which replay steps past where nothing after reads it. `url` is
/// the request as far as it was built, where a value made over it was what failed.
pub(crate) fn refusal_of(stuck: &route::Stuck, n: usize, step: &Step, built: Option<&route::Built>) -> (ReplayError, bool) {
    use route::Why;
    let loc = || stuck.at.as_ref().map(loc_of).unwrap_or(Loc::Url);
    let url = || step.url.clone();
    match &stuck.why {
        Why::Slot(name) => (ReplayError::MissingInput(name.clone()), false),
        // A value of a field: what replay's fields would not have found either, and may step past.
        Why::Source { .. } | Why::Short => (ReplayError::SourceMissing { step: n, url: url(), loc: loc() }, true),
        // A list with a hole in it, as the body is written: replay says it the same way, and does not step past it.
        Why::Gap | Why::NotWrapped => (ReplayError::SourceMissing { step: n, url: url(), loc: loc() }, false),
        Why::File { slot, reason } => (ReplayError::File { input: slot.clone(), reason: reason.clone() }, false),
        Why::Needs(_) | Why::NotSent(_) | Why::Unbuilt => (ReplayError::NeedsBrowser { step: n, url: built.map(|b| b.url.to_string()).unwrap_or_else(url), loc: loc() }, false),
        Why::Body => (ReplayError::UnsupportedBody { step: n, url: url() }, false),
        Why::Breaks { part } => (ReplayError::BreaksBody { step: n, url: url(), part: part.clone() }, false),
        Why::BadUrl(why) => (ReplayError::BadUrl(why.clone()), false),
        Why::OtherOrigin { own, to } => (ReplayError::Transport(format!("an earlier answer handed {own} over to {to}, another origin: the node doesn't send it there")), false),
        // The caller's value is not a date, a time or a number in the form the route reads: nothing is sent, as the
        // site would be asked for another value than the caller's.
        Why::Unread(_) => (ReplayError::Refused(stuck.to_string()), false),
        // The caller's word is none the site's own table lists: no code to send, so nothing is sent.
        Why::NotListed(_) => (ReplayError::Refused(stuck.to_string()), false),
    }
}

#[cfg(test)]
thread_local! {
    /// How many requests, and how many refusals, this thread's replays were held to the filler on: a test reads it
    /// to say the comparison ran.
    pub(crate) static HELD: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

/// Says a difference between replay and the filler: a failed test in this crate, a line in the log elsewhere.
fn differs(step: &Step, what: String) {
    let said = format!("the body's filler and replay differ at {} {}: {what}", step.method, step.url);
    if cfg!(test) {
        panic!("{said}");
    }
    eprintln!("   [fill] {said}");
}

/// Holds the body's filler and the graph's own builders to each other on one step, whichever of them sent: the same
/// finished request (its method, address, headers and body, the values made over it written in) at the same rung, or
/// the same refusal at the same place. `fields` is what the graph's builders made: the request and its rung, or the
/// error replay gives.
pub(crate) fn held_alike(step: &Step, filled: &Result<route::Built, (route::Stuck, Option<route::Built>)>, fields: Result<(&Request, crate::rung::Rung), &ReplayError>) {
    match (filled, fields) {
        (Ok(built), Ok((req, rung))) => {
            #[cfg(test)]
            HELD.with(|held| held.set((held.get().0 + 1, held.get().1)));
            if built.method != req.method {
                differs(step, format!("the method: {} against {}", built.method, req.method));
            }
            if built.url != req.url {
                differs(step, format!("the address: {} against {}", built.url, req.url));
            }
            if built.headers != req.headers {
                differs(step, format!("the headers: {:?} against {:?}", built.headers, req.headers));
            }
            if built.body.as_deref().map(str::as_bytes) != req.body.as_deref() {
                differs(step, format!("the body: {:?} against {:?}", built.body, req.text()));
            }
            if rung_of(built) != rung {
                differs(step, format!("the rung: {:?} against {rung:?}", rung_of(built)));
            }
        }
        (Err((stuck, _)), Ok(_)) => differs(step, format!("replay built a request, and the filler stopped ({stuck})")),
        (Ok(_), Err(refusal)) => differs(step, format!("replay stopped ({refusal}), and the filler built a request")),
        (Err((stuck, built)), Err(refusal)) => {
            #[cfg(test)]
            HELD.with(|held| held.set((held.get().0, held.get().1 + 1)));
            // The same kind of refusal, at the same place: replay's error for the filler's stop, read the same way.
            let (theirs, _) = refusal_of(stuck, 0, step, built.as_ref());
            // Where it stopped: the place, the caller's value, or the part of the body.
            let place = |e: &ReplayError| match e {
                ReplayError::SourceMissing { loc, .. } | ReplayError::NeedsBrowser { loc, .. } => Some(loc.to_string()),
                ReplayError::MissingInput(name) | ReplayError::File { input: name, .. } => Some(name.clone()),
                ReplayError::BreaksBody { part, .. } => Some(part.clone()),
                _ => None,
            };
            let same = std::mem::discriminant(&theirs) == std::mem::discriminant(refusal) && place(&theirs) == place(refusal);
            if !same {
                differs(step, format!("replay stopped ({refusal}), and the filler stopped for another reason ({stuck})"));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::signing::compute_with;

    /// A world with a fixed clock and fixed chance, so a signature made twice is the same signature.
    struct Still;
    impl route::World for Still {
        fn slot(&self, _: &str) -> Option<String> {
            None
        }
        fn cookie(&self, _: &str) -> Option<String> {
            None
        }
        fn read(&self, _: &str, _: &route::At) -> Option<String> {
            None
        }
        fn answered(&self, _: &str) -> bool {
            false
        }
        fn fresh(&mut self, id: &str, _: route::Clock) -> String {
            id.to_string()
        }
        fn now_ms(&self) -> u64 {
            1_794_198_118_858
        }
        fn digits(&mut self, n: usize) -> String {
            "4".repeat(n)
        }
        fn file(&self, _: &str, _: route::FileFact) -> Result<String, String> {
            Err("no files".into())
        }
        fn same_site(&self, a: &str, b: &str) -> bool {
            a == b
        }
    }

    /// Every part a recipe may hold, as an expression: the digest the body makes over a request is the digest the
    /// recipe makes over it.
    #[test]
    fn a_recipe_as_an_expression_makes_the_recipes_own_value() {
        let request = Request {
            method: "post".into(),
            url: "https://air.example/api/search?from=sin&t=1794198116912".parse().unwrap(),
            exchange: 0,
            headers: vec![("cookie".into(), "GUID=0903410231; token=abc_1800; other=x".into())],
            body: Some(br#"{"to":"tyo"}"#.to_vec()),
        };
        let cookies = vec![("GUID".to_string(), "0903410231".to_string()), ("token".to_string(), "abc_1800".to_string()), ("other".to_string(), "x".to_string())];
        let built = route::Built { method: request.method.clone(), url: request.url.clone(), headers: request.headers.clone(), body: request.text().map(String::from), made: vec![], ways: Vec::new() };
        for algo in [Algo::Md5, Algo::Sha1, Algo::Sha256] {
            for separator in [";", "&", ""] {
                let recipe = Recipe {
                    algo,
                    separator: separator.into(),
                    parts: vec![
                        Part::Path,
                        Part::Method,
                        Part::Body,
                        Part::Cookie { name: "GUID".into() },
                        Part::Constant { value: String::new() },
                        Part::Fresh { template: "-{ms}-{d7}-{s}".into() },
                        Part::Query { key: "t".into() },
                        Part::CookiePiece { name: "token".into(), separator: "_".into(), index: 0 },
                    ],
                };
                let theirs = compute_with(&recipe, &request, request.text(), &cookies, 1_794_198_118_858, |n| "4".repeat(n));
                let ours = recipe_expr(&recipe).eval(&mut route::expr::Cx { world: &mut Still, host: None, sent: Some(&built) });
                assert_eq!(ours.ok(), theirs.map(route::Outcome::Is), "{algo:?} joined by {separator:?}");
            }
        }
        // A part the request does not carry makes no value, for the recipe and for the expression alike; but a cookie
        // the session doesn't hold yet is signed over as nothing when a call is made, by replay's first call
        // (`compute_before_token`) and the expression alike: a gateway hands its token over to that call.
        let recipe = Recipe { algo: Algo::Md5, separator: ";".into(), parts: vec![Part::Path, Part::Header { name: "x-absent".into() }] };
        assert_eq!(compute_with(&recipe, &request, None, &cookies, 0, |n| "4".repeat(n)), None);
        assert!(recipe_expr(&recipe).eval(&mut route::expr::Cx { world: &mut Still, host: None, sent: Some(&built) }).is_err());
        for absent in [Part::Cookie { name: "absent".into() }, Part::CookiePiece { name: "absent".into(), separator: "_".into(), index: 0 }] {
            let recipe = Recipe { algo: Algo::Md5, separator: ";".into(), parts: vec![Part::Path, absent] };
            assert_eq!(compute_with(&recipe, &request, None, &cookies, 0, |n| "4".repeat(n)), None, "learning makes no value from a gap");
            let theirs = crate::signing::compute_before_token(&recipe, &request, None, &cookies, 0, |n| "4".repeat(n));
            assert!(theirs.is_some(), "signed over nothing in its place");
            let ours = recipe_expr(&recipe).eval(&mut route::expr::Cx { world: &mut Still, host: None, sent: Some(&built) });
            assert_eq!(ours.ok(), theirs.map(route::Outcome::Is));
        }
    }

    /// What a value is written as is the same text from either side: the body's own writers are not a second
    /// reading of how a place writes a value.
    #[test]
    fn a_value_is_written_the_same_by_the_graph_and_by_the_body() {
        let values = ["desk lamp", "a\"b\\c", "été & co/über", "Tokyo", "", "x+y=z", "ｆｕｌｌ width"];
        for written in [Written::Plain, Written::Json, Written::Percent, Written::Plus, Written::Upper, Written::Lower, Written::Dashed] {
            for value in values {
                assert_eq!(how_of(written).write(value), written.write(value), "{written:?} of {value:?}");
            }
        }
        for wrap in [Wrap::Base64, Wrap::Base64NoPad, Wrap::Base64Url, Wrap::Base64UrlNoPad] {
            for value in values {
                let closed = wrap.close(value);
                assert_eq!(wrap_of(wrap).close(value), closed);
                assert_eq!(wrap_of(wrap).open(&closed), wrap.open(&closed));
            }
        }
        for (value, part, now) in [("the lamp and lamps", "lamp", "desk"), ("address dress", "dress", "coat"), ("t:lamp", "lamp", "x"), ("nothing here", "lamp", "x"), ("a.lamp.lamp", "lamp", "y")] {
            assert_eq!(route::expr::swapped(value, part, now), crate::graph::swapped(value, part, now), "{part} in {value}");
        }
    }

    /// A transport that answers every request with an empty reply, and holds a cookie for every name when `jar`.
    struct Empty {
        jar: bool,
    }
    impl Fetch for Empty {
        fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            Ok(Exchange {
                method: req.method.clone(),
                url: req.url.clone(),
                request_headers: vec![],
                request_body: None,
                status: 200,
                response_headers: vec![],
                response_body: Some("{}".into()),
                response_mime: "application/json".into(),
                resource_type: Some("XHR".into()),
                main_frame: None,
            })
        }
        fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            self.fetch(req)
        }
        fn minted(&self, name: &str) -> Option<String> {
            self.jar.then(|| format!("held-{name}"))
        }
    }

    /// A search call a page's script made at `url`, as a walk holds it.
    fn searched(url: &str) -> Exchange {
        Exchange {
            method: "GET".into(),
            url: url.parse().unwrap(),
            request_headers: vec![("x-client".into(), "web".into())],
            request_body: None,
            status: 200,
            response_headers: vec![],
            response_body: Some(r#"{"items":[{"name":"lamp"}]}"#.into()),
            response_mime: "application/json".into(),
            resource_type: Some("XHR".into()),
            main_frame: None,
        }
    }

    fn one_call() -> Graph {
        let search = searched("https://shop.example/api/search?q=lamp&n=10");
        crate::graph::build(&[crate::trace::Trace { exchanges: vec![search], inputs: vec![crate::trace::Input::new("q", "lamp")] }], |_| true).unwrap()
    }

    /// A transport that answers a request at a path it holds a reply for with that reply, and any other as [`Empty`]
    /// does, and keeps every request it is asked for, whole.
    #[derive(Default)]
    pub(crate) struct Kept {
        pub replies: HashMap<String, String>,
        pub jar: bool,
        pub sent: Vec<String>,
    }
    impl Fetch for Kept {
        fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            self.sent.push(format!("{} {} {:?} {:?}", req.method, req.url, req.headers, req.text()));
            let mut reply = Empty { jar: self.jar }.fetch(req)?;
            if let Some(body) = self.replies.get(req.url.path()) {
                reply.response_body = Some(body.clone());
            }
            Ok(reply)
        }
        fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            self.fetch(req)
        }
        fn minted(&self, name: &str) -> Option<String> {
            self.jar.then(|| format!("held-{name}"))
        }
    }

    /// A stored value at call time has one source, the node's storage beside the jar (`Fetch::stored`): a program of
    /// the site's own that reads the page's storage (`signed-reads`' seed) is fed from it, as a place that sends the
    /// stored value whole is, and never from the bare sandbox's environment.
    #[test]
    fn a_stored_value_at_call_time_is_read_from_the_nodes_storage_alone() {
        struct Stores;
        impl Fetch for Stores {
            fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                Empty { jar: false }.fetch(req)
            }
            fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                self.fetch(req)
            }
            fn stored(&self, area: route::expr::Area, key: &str) -> Option<String> {
                (area == route::expr::Area::Local && key == "seed").then(|| "sd-kept".to_string())
            }
            fn environment(&self) -> crate::generated::Environment {
                let mut env = crate::generated::Environment::default();
                env.storage.local.insert("seed".into(), "sd-environment".into());
                env
            }
        }
        let stored = || Expr::Stored { area: route::expr::Area::Local, key: "seed".into() };
        let mut holes = vec![a_hole(Place::Header("x-seed".into()), stored())];
        if crate::sandbox::runtime().is_some() {
            let source = "function sign(ctx) { return 'sig:' + (localStorage.getItem('seed') || ''); }".to_string();
            holes.push(a_hole(Place::Header("x-sig".into()), Expr::ProgramReading { source, reads: vec![route::Feed { read: route::Reach::Local("seed".into()), from: stored() }], evidence: None }));
        }
        let body = body_of(vec![script_step("x0", "/api/search", holes, &serde_json::json!({}))]);
        let graph = skeleton(&body);
        let built = filled_from(&body.steps[0], &graph, &asked("lamp"), &Stores, &HashMap::new(), &HashMap::new(), Reading::take()).expect("the step builds");
        let header = |name: &str| built.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
        assert_eq!(header("x-seed").as_deref(), Some("sd-kept"), "a place that sends the stored value whole");
        if crate::sandbox::runtime().is_some() {
            assert_eq!(header("x-sig").as_deref(), Some("sig:sd-kept"), "a program that reads the storage is fed the node's storage");
        }
    }

    /// A script's GET at `path` of shop.example, answering as `answer` is shaped, with these holes.
    fn script_step(id: &str, path: &str, holes: Vec<route::Hole>, answer: &serde_json::Value) -> route::Step {
        route::Step { id: id.into(), method: "GET".into(), url: format!("https://shop.example{path}"), holes, body: None, expect: 200, script: Some(route::Caller { origin: None }), page: false, writes: false, on_load: false, sets_cookie: false, lifetime: None, shape: Some(crate::graph::shape(answer)) }
    }

    fn a_hole(at: Place, expr: Expr) -> route::Hole {
        route::Hole { at, ways: vec![Way { rung: 0, expr }], over: false, open: false }
    }

    /// A body of these steps whose answer is the last, with the slot `q`.
    fn body_of(steps: Vec<route::Step>) -> route::Route {
        let slot = route::Slot { name: "q".into(), secret: false, example: None, choices: Vec::new() };
        route::Route { v: route::VERSION, tests: Vec::new(), plan: None, meaning: Default::default(), site: "shop.example".into(), slots: vec![slot], answer: route::Answer { step: steps.last().map(|s| s.id.clone()).unwrap_or_default(), page: false, decode: None }, steps }
    }

    fn asked(q: &str) -> HashMap<String, String> {
        HashMap::from([("q".to_string(), q.to_string())])
    }

    /// The word written with a plus for each space, then percent-encoded: a way no graph says.
    fn written_twice() -> Expr {
        Expr::Written { of: Box::new(Expr::Written { of: Box::new(Expr::Slot { name: "q".into(), or: Some("red lamp".into()), optional: false }), how: route::How::Plus }), how: route::How::Percent }
    }

    /// A graph's script step at `path` of shop.example, as exchange `n`, with these fields (JSON as a route file holds
    /// them).
    fn graph_step_at(n: usize, path: &str, fields: serde_json::Value, answer: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({ "exchange": n, "method": "GET", "status": 200, "url": format!("https://shop.example{path}"), "fields": fields, "needs_browser": false, "response_shape": crate::graph::shape(answer) })
    }

    fn the_graph(steps: Vec<serde_json::Value>) -> Graph {
        serde_json::from_value(serde_json::json!({ "provisional": false, "steps": steps })).unwrap()
    }

    fn query_input(key: &str, name: &str, default: &str) -> serde_json::Value {
        serde_json::json!({ "loc": { "in": "query", "key": key }, "class": "input", "name": name, "secret": false, "default": default })
    }

    fn sent_query(sent: &str, key: &str) -> Option<String> {
        let url: url::Url = sent.split(' ').nth(1)?.parse().ok()?;
        url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
    }

    /// A pass that opened an optional input on the graph after the body was written (the next page's handle) is in
    /// what runs: the overlay is the graph with the body's own hole laid over it, so a call for the next page sends the
    /// handle, and the word as the body writes it.
    #[test]
    fn a_slot_a_later_pass_opened_on_the_graph_is_sent_through_the_body() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let stored = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice())], &items)]);
        let mut graph = the_graph(vec![graph_step_at(0, "/api/search?q={q}", serde_json::json!([query_input("q", "q", "red lamp")]), &items)]);
        crate::paging::place_optional(&mut graph.steps[0], &Loc::Query("page_handle".into()), "page_handle", None);
        let laid = overlay(&graph, Some(&stored));
        assert_eq!(laid.laid, vec![("x0".to_string(), Place::Query("q".into()))]);
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), ..Kept::default() };
        let next = HashMap::from([("q".to_string(), "red lamp".to_string()), ("page_handle".to_string(), "after-6".to_string())]);
        crate::replay::replay_body(&laid.body, &next, &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sent_query(&site.sent[0], "page_handle").as_deref(), Some("after-6"), "{}", site.sent[0]);
        assert_eq!(sent_query(&site.sent[0], "q").as_deref(), Some("red%2Blamp"));
        // The first page, asked without the handle, sends none.
        crate::replay::replay_body(&laid.body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sent_query(&site.sent[1], "page_handle"), None, "{}", site.sent[1]);
    }

    /// A hole a graph cannot say is the stored body's in what runs; one a graph says is the graph's, whatever the
    /// body wrote there.
    #[test]
    fn a_hole_a_graph_cannot_say_survives_the_overlay() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let own = a_hole(Place::Query("lang".into()), Expr::text("de"));
        let stored = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice()), own.clone()], &items)]);
        assert!(!a_graph_says(&stored, &stored.steps[0], &stored.steps[0].holes[0]) && a_graph_says(&stored, &stored.steps[0], &own));
        let graph = the_graph(vec![graph_step_at(0, "/api/search?q={q}&lang=en", serde_json::json!([query_input("q", "q", "red lamp"), { "loc": { "in": "query", "key": "lang" }, "class": "constant", "value": "en", "origin": null }]), &items)]);
        let laid = overlay(&graph, Some(&stored));
        let hole = |at: &str| laid.body.steps[0].holes.iter().find(|h| h.at == Place::Query(at.into())).cloned().unwrap();
        assert_eq!(hole("q"), stored.steps[0].holes[0], "the body's own way");
        assert_eq!(hole("lang").ways[0].expr, Expr::text("en"), "the graph's, as it stands");
        // A body whose every hole a graph says lays nothing: what runs is the graph's own.
        assert!(overlay(&graph, Some(&body_of(vec![script_step("x0", "/api/search", vec![own], &items)]))).laid.is_empty());
    }

    /// Where each value of a route comes from is read off the way its body makes it (`route.value-dag`), one reader for
    /// the coverage reading and the opaque leaves: the caller's word, a constant, the session, an earlier answer, the
    /// clock, a digest, a program, the page's function, the walk's value recalled, the page's code alone. A value made
    /// of several is the dearest of them. A value is an opaque leaf when only the page's code makes it, or when the walk
    /// shows it made anew on every call and the route only recalls it; the page's function is no opaque leaf.
    #[test]
    fn the_coverage_reading_counts_each_value_by_the_way_its_body_makes_it() {
        let items = serde_json::json!({ "items": [] });
        let header = |key: &str| serde_json::json!({ "in": "header", "key": key });
        let fields = serde_json::json!([
            query_input("q", "q", "lamp"),
            { "loc": { "in": "query", "key": "lang" }, "class": "constant", "value": "en", "origin": null },
            { "loc": header("x-sid"), "class": "minted", "name": "sid" },
            { "loc": header("x-token"), "class": "derived", "origin": { "exchange": 0, "url": "https://shop.example/api/token", "at": { "from": "json", "pointer": "/t" }, "wrap": ["Bearer ", ""] } },
            { "loc": header("x-ts"), "class": "fresh", "value": "t-1700000000000", "id": "1700000000000", "clock": "millis" },
            { "loc": header("x-sign"), "class": "recipe", "recipe": { "algo": "md5", "separator": ";", "parts": [{ "part": "path" }, { "part": "fresh", "template": "{ms}" }] } },
            { "loc": header("x-gen"), "class": "generated", "program": "function sign(ctx){return ctx.path}", "evidence": { "header": "x-gen", "sightings": 2, "proposed_by": "agent", "evidence_hash": "0" } },
            { "loc": header("x-req"), "class": "unconfirmed", "value": "r-1" },
            { "loc": header("x-ab"), "class": "unconfirmed", "value": "ab-1" },
        ]);
        let mut step = graph_step_at(1, "/api/search?q={q}&lang=en", fields, &items);
        step["page_producers"] = serde_json::json!([
            { "loc": header("x-made"), "producer": { "script": "https://shop.example/app.js", "at": 0 }, "recalled": "m-1",
              "function": { "module": "100", "export": "kc", "args": [{ "from": "call", "field": "path" }] } },
            { "loc": header("x-boot"), "producer": { "script": "https://shop.example/app.js", "at": 9 } },
        ]);
        let graph = the_graph(vec![graph_step_at(0, "/api/token", serde_json::json!([]), &serde_json::json!({ "t": "x" })), step]);
        let sources: Vec<(String, Source)> = sources(&graph).into_iter().filter(|(i, _, _)| *i == 1).map(|(_, at, s)| (at.to_string(), s)).collect();
        let of = |place: &str| sources.iter().find(|(at, _)| at.contains(place)).map(|(_, s)| *s);
        assert_eq!(of("q"), Some(Source::Input));
        assert_eq!(of("lang"), Some(Source::Constant));
        assert_eq!(of("x-sid"), Some(Source::Session));
        assert_eq!(of("x-token"), Some(Source::Answer), "a reply's value inside text of the walk's");
        assert_eq!(of("x-ts"), Some(Source::Clock));
        assert_eq!(of("x-sign"), Some(Source::Expression), "a digest over the request and the clock");
        assert_eq!(of("x-gen"), Some(Source::Program));
        assert_eq!(of("x-req"), Some(Source::Recalled));
        assert_eq!(of("x-made"), Some(Source::Function));
        assert_eq!(of("x-boot"), Some(Source::PageCode));

        // x-req goes out anew on each of two calls the walk made; x-ab the same on both.
        let call = |req: &str| Exchange {
            method: "GET".into(),
            url: "https://shop.example/api/search?q=lamp".parse().unwrap(),
            request_headers: vec![("x-req".into(), req.into()), ("x-ab".into(), "ab-1".into())],
            request_body: None,
            status: 200,
            response_headers: vec![],
            response_body: Some("{}".into()),
            response_mime: "application/json".into(),
            resource_type: Some("Fetch".into()),
            main_frame: None,
        };
        let trace = crate::trace::Trace { exchanges: vec![call("r-1"), call("r-2")], inputs: vec![] };
        let leaves: Vec<(String, &str)> = opaque_leaves(&graph, &trace).into_iter().map(|(_, place, why)| (place, why)).collect();
        assert_eq!(leaves, vec![("header:x-req".to_string(), "made anew on every call, only ever recalled"), ("header:x-boot".to_string(), "only the page's own code makes it")]);
        assert_eq!(crate::graph::opaque_leaves(&graph, &trace).len(), 2, "the graph's reading is this one");

        // Every Source variant renders its reading label, empty holes and rung-0 Nothing classify cleanly,
        // function_way maps every text call field and literal while declining Headers, and opaque_leaves formats
        // query/json/other places too.
        for src in [
            Source::Constant,
            Source::Input,
            Source::Session,
            Source::Answer,
            Source::Clock,
            Source::Expression,
            Source::Recalled,
            Source::Function,
            Source::Program,
            Source::PageCode,
        ] {
            assert!(!src.said().is_empty());
        }
        assert_eq!(Source::of_hole(&route::Hole { at: Place::Header("x".into()), ways: vec![], over: false, open: false }), Source::PageCode);
        assert_eq!(Source::of_hole(&route::Hole { at: Place::Header("x".into()), ways: vec![Way { rung: 0, expr: Expr::Nothing { after: Some("s0".into()) } }], over: false, open: false }), Source::Constant);
        assert_eq!(Source::of_hole(&route::Hole { at: Place::Header("x".into()), ways: vec![Way { rung: 0, expr: Expr::Recalled { was: "v".into() } }], over: false, open: false }), Source::Recalled);

        use crate::graph::{Arg, CallField, PageFunction};
        let all = PageFunction {
            module: "1".into(),
            export: "e".into(),
            args: vec![
                Arg::Literal { value: "lit".into() },
                Arg::Call { field: CallField::Origin },
                Arg::Call { field: CallField::Host },
                Arg::Call { field: CallField::Path },
                Arg::Call { field: CallField::Method },
                Arg::Call { field: CallField::Url },
                Arg::Call { field: CallField::Search },
                Arg::Call { field: CallField::Body },
            ],
        };
        assert!(matches!(function_way(&all), Some(Expr::Function { args, .. }) if args.len() == 8));
        let with_headers = PageFunction { module: "1".into(), export: "e".into(), args: vec![Arg::Call { field: CallField::Headers }] };
        assert_eq!(function_way(&with_headers), None);

        let mut places_step = graph_step_at(0, "/api/search?q=1", serde_json::json!([]), &items);
        places_step["page_producers"] = serde_json::json!([
            { "loc": { "in": "query", "key": "sig" }, "producer": { "script": "https://shop.example/app.js", "at": 0 } },
            { "loc": { "in": "json", "key": "/sig" }, "producer": { "script": "https://shop.example/app.js", "at": 1 } },
            { "loc": { "in": "cookie", "key": "sig" }, "producer": { "script": "https://shop.example/app.js", "at": 2 } },
        ]);
        let places_leaves: Vec<String> = opaque_leaves(&the_graph(vec![places_step]), &crate::trace::Trace { exchanges: vec![], inputs: vec![] }).into_iter().map(|(_, p, _)| p).collect();
        assert!(places_leaves.iter().any(|p| p == "query:sig") && places_leaves.iter().any(|p| p == "body:/sig") && places_leaves.len() == 3, "{places_leaves:?}");
    }

    /// A read the site refuses is made again one way down for each value the page makes anew on every call (a hole with
    /// the first learn's value among its ways: `route.value-dag`, `learn.rung`): the value made for this call, refused,
    /// gives way to the first learn's; that refused too, the browser makes the call. Only the holes made per call move,
    /// a site that takes the recalled value answers the call, and a step that may change the site is sent once,
    /// whatever it answers.
    #[test]
    fn a_refused_read_drops_its_per_call_holes_one_way_then_the_browser() {
        struct Refuses {
            takes: Option<&'static str>,
            sent: Vec<String>,
        }
        impl Fetch for Refuses {
            fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                let sig = req.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("x-sig")).map(|(_, v)| v.clone()).unwrap_or_default();
                self.sent.push(sig.clone());
                let mut reply = Empty { jar: false }.fetch(req)?;
                reply.response_body = Some(r#"{"items":[{"name":"red lamp"}]}"#.into());
                if self.takes != Some(sig.as_str()) {
                    reply.status = 404;
                    reply.response_body = Some(r#"{"errors":[{"message":"no"}]}"#.into());
                }
                Ok(reply)
            }
            fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                self.fetch(req)
            }
        }
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let sig = route::Hole { at: Place::Header("x-sig".into()), ways: vec![Way { rung: 0, expr: Expr::Stamp { form: "made-{ms}".into() } }, Way { rung: 0, expr: Expr::Recalled { was: "walked-sig".into() } }], over: false, open: false };
        let q = a_hole(Place::Query("q".into()), Expr::Slot { name: "q".into(), or: None, optional: false });
        let read = body_of(vec![script_step("x0", "/api/search", vec![q.clone(), sig.clone()], &items)]);

        let mut takes_the_recall = Refuses { takes: Some("walked-sig"), sent: Vec::new() };
        crate::replay::replay_body(&read, &asked("lamp"), &mut takes_the_recall).unwrap_or_else(|e| panic!("the recalled value is taken: {e}"));
        assert_eq!(takes_the_recall.sent.len(), 2, "made for the call, then recalled: {:?}", takes_the_recall.sent);
        assert!(takes_the_recall.sent[0].starts_with("made-") && takes_the_recall.sent[1] == "walked-sig");

        let mut takes_nothing = Refuses { takes: None, sent: Vec::new() };
        let err = crate::replay::replay_body(&read, &asked("lamp"), &mut takes_nothing).unwrap_err();
        assert!(matches!(err, ReplayError::NeedsBrowser { step: 1, .. }), "the recall refused, the browser's: {err:?}");
        assert_eq!(takes_nothing.sent.len(), 2, "never a third send of the same read");

        let mut fixed = read.clone();
        fixed.steps[0].holes[1].ways.truncate(1);
        let mut once = Refuses { takes: None, sent: Vec::new() };
        assert!(matches!(crate::replay::replay_body(&fixed, &asked("lamp"), &mut once), Err(ReplayError::Failed { .. })), "a value not made per call is no reason to send again");
        assert_eq!(once.sent.len(), 1);

        let mut write = read.clone();
        write.steps[0].method = "POST".into();
        write.steps[0].url = "https://shop.example/api/cart/checkout".into();
        write.steps[0].writes = true;
        let mut sent_once = Refuses { takes: Some("walked-sig"), sent: Vec::new() };
        assert!(crate::replay::replay_body(&write, &asked("lamp"), &mut sent_once).is_err(), "a refused write is the caller's to see");
        assert_eq!(sent_once.sent.len(), 1, "a step that may change the site is sent once");
    }

    /// A value the page makes anew on every call, written by an export of the page's own module, is a hole of its step
    /// (`route.value-dag`): its ways are that function, handed the request as it is sent, then the value the first
    /// learn's request carried. The step is the body's to make, no longer the page's: a call makes the value by running
    /// the page's own export in the sandbox, on the page the route carries, and where no page code runs the first
    /// learn's value goes. A page-made value with no function of the page's to call stays the page's to make.
    #[test]
    fn a_page_made_value_the_pages_function_makes_is_a_hole_it_fills_then_the_walks_value() {
        let items = serde_json::json!({ "items": [] });
        let mut step = graph_step_at(0, "/api/search?q={q}", serde_json::json!([query_input("q", "q", "lamp")]), &items);
        step["page_signed"] = serde_json::json!(true);
        step["needs_browser"] = serde_json::json!(true);
        step["page_producers"] = serde_json::json!([{
            "loc": { "in": "header", "key": "x-sig" },
            "producer": { "script": "https://cdn.app.example/main.js", "at": 0 },
            "recalled": "walked-sig",
            "function": { "module": "100", "export": "kc", "args": [{ "from": "call", "field": "origin" }, { "from": "call", "field": "path" }, { "from": "call", "field": "method" }] },
        }]);
        let graph = the_graph(vec![step.clone()]);
        let body = from_graph(&graph, "shop.example");
        let sent = |part: route::Sent| Expr::Sent { part };
        let hole = body.steps[0].holes.iter().find(|h| h.at == Place::Header("x-sig".into())).expect("a hole for the value the page makes");
        assert_eq!(
            hole.ways,
            vec![
                Way { rung: 2, expr: Expr::Function { module: "100".into(), export: "kc".into(), args: vec![sent(route::Sent::Origin), sent(route::Sent::Pathname), sent(route::Sent::Method)] } },
                Way { rung: 0, expr: Expr::Recalled { was: "walked-sig".into() } },
            ],
            "the page's function, then the first learn's value"
        );
        assert!(!body.steps[0].page, "every value the page made has a way of the body's: the step is the body's to make");

        let mut bare = step.clone();
        bare["page_producers"][0].as_object_mut().unwrap().remove("function");
        let without = from_graph(&the_graph(vec![bare]), "shop.example");
        assert!(without.steps[0].page && !without.steps[0].holes.iter().any(|h| h.at == Place::Header("x-sig".into())), "with no function to call, the page makes it");

        let header = |built: &route::Built| built.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("x-sig")).map(|(_, v)| v.clone());
        let built = filled_from(&body.steps[0], &graph, &asked("kettle"), &Empty { jar: false }, &HashMap::new(), &HashMap::new(), Reading::take()).expect("the step builds");
        assert_eq!(header(&built).as_deref(), Some("walked-sig"), "no page code runs here: the first learn's value");

        if !crate::sandbox::available() {
            eprintln!("no signing runtime on this machine: the page's function is not run");
            return;
        }
        struct Page;
        impl Fetch for Page {
            fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                Empty { jar: false }.fetch(req)
            }
            fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                self.fetch(req)
            }
            fn environment(&self) -> crate::generated::Environment {
                use crate::slice::module_call_tests::{CHUNK, MAIN, RUNTIME};
                crate::generated::Environment {
                    page_url: Some("https://shop.example/search".into()),
                    html: Some("<html><head></head><body></body></html>".into()),
                    scripts: [("https://cdn.app.example/runtime.js", RUNTIME), ("https://cdn.app.example/main.js", MAIN), ("https://cdn.app.example/chunk7.js", CHUNK)].iter().map(|(u, b)| (u.to_string(), b.to_string())).collect(),
                    ..crate::generated::Environment::default()
                }
            }
        }
        let built = filled_from(&body.steps[0], &graph, &asked("kettle"), &Page, &HashMap::new(), &HashMap::new(), Reading::take()).expect("the step builds");
        assert_eq!(header(&built).as_deref(), Some("sig:/api/search:GET"), "the page's own export, run on the route's page, for this request");
        assert_eq!(built.rung(), 2);
    }

    /// A step the graph reads as the page's to make only because it could not say one value (it reads that value as
    /// computed by the page's code) is the body's to make once the body says the value: plain, no browser. One the walk
    /// saw the page make whole is still the page's.
    #[test]
    fn a_step_the_page_made_only_for_a_value_the_body_says_is_the_bodys() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let stored = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice())], &items)]);
        let computed = serde_json::json!([{ "loc": { "in": "query", "key": "q" }, "class": "computed" }]);
        let graph = the_graph(vec![graph_step_at(0, "/api/search?q={q}", computed.clone(), &items)]);
        assert!(graph.steps[0].is_page_signed() && from_graph(&graph, "shop.example").steps[0].page);
        let laid = overlay(&graph, Some(&stored));
        assert!(!laid.body.steps[0].page, "the body says the value the page was to make");
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), ..Kept::default() };
        crate::replay::replay_body(&laid.body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sent_query(&site.sent[0], "q").as_deref(), Some("red%2Blamp"));
        let mut whole = graph.clone();
        whole.steps[0].page_signed = true;
        assert!(overlay(&whole, Some(&stored)).body.steps[0].page, "a step the page makes whole stays the page's");
    }

    /// The two learners number a walk's calls each its own way (the classifier counts only the calls it keeps; the
    /// lab, every call of the walk): a stored step is the graph's step that makes the same call, whatever either names
    /// it, and what a laid hole reads is read from the graph's step that is the same call.
    #[test]
    fn a_step_is_known_by_the_call_it_makes_not_by_its_number() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let reads = Expr::Written { of: Box::new(Expr::Written { of: Box::new(Expr::Read { step: "x14".into(), at: route::At::Json { pointer: "/token".into() } }), how: route::How::Plus }), how: route::How::Percent };
        let token = script_step("x14", "/api/token", vec![], &serde_json::json!({ "token": "a b" }));
        let search = script_step("x15", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice()), a_hole(Place::Header("x-token".into()), reads)], &items);
        let stored = body_of(vec![token, search]);
        let header = serde_json::json!({ "loc": { "in": "header", "key": "x-token" }, "class": "constant", "value": "a b", "origin": null });
        let graph = the_graph(vec![graph_step_at(0, "/api/token", serde_json::json!([]), &serde_json::json!({ "token": "a b" })), graph_step_at(1, "/api/search?q={q}", serde_json::json!([query_input("q", "q", "red lamp"), header]), &items)]);
        let laid = overlay(&graph, Some(&stored));
        assert_eq!(laid.laid, vec![("x1".to_string(), Place::Query("q".into())), ("x1".to_string(), Place::Header("x-token".into()))], "{:?}", laid.dropped);
        let mut site = Kept { replies: HashMap::from([("/api/token".to_string(), r#"{"token":"a b"}"#.to_string()), ("/api/search".to_string(), items.to_string())]), ..Kept::default() };
        crate::replay::replay_body(&laid.body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert!(site.sent[1].contains(r#""x-token", "a%2Bb""#), "read from the graph's step that is the same call: {}", site.sent[1]);
    }

    /// A step a shorter chain cut from the graph is not run, whatever the body said of it, and a hole of the body
    /// that read it has nothing to read and is dropped, said; the call's own hole a graph cannot say still runs.
    #[test]
    fn a_step_a_shorter_chain_cut_is_not_run() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let token = script_step("x0", "/api/token", vec![a_hole(Place::Query("q".into()), written_twice())], &serde_json::json!({ "token": "t" }));
        let reads = Expr::Written { of: Box::new(Expr::Written { of: Box::new(Expr::Read { step: "x0".into(), at: route::At::Json { pointer: "/token".into() } }), how: route::How::Plus }), how: route::How::Percent };
        let search = script_step("x1", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice()), a_hole(Place::Header("x-token".into()), reads)], &items);
        let stored = body_of(vec![token, search]);
        let graph = the_graph(vec![graph_step_at(1, "/api/search?q={q}", serde_json::json!([query_input("q", "q", "red lamp"), { "loc": { "in": "header", "key": "x-token" }, "class": "constant", "value": "t", "origin": null }]), &items)]);
        let laid = overlay(&graph, Some(&stored));
        assert_eq!(laid.body.steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["x1"]);
        assert_eq!(laid.laid, vec![("x1".to_string(), Place::Query("q".into()))]);
        assert_eq!(laid.dropped.len(), 2, "{:?}", laid.dropped);
        assert!(laid.dropped.iter().any(|d| d.contains("no such call")) && laid.dropped.iter().any(|d| d.contains("reads step x0")), "{:?}", laid.dropped);
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), ..Kept::default() };
        crate::replay::replay_body(&laid.body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(site.sent.len(), 1);
        assert!(site.sent[0].contains("/api/search") && site.sent[0].contains(r#""x-token", "t""#), "{}", site.sent[0]);
    }

    /// A header a pass moved to the jar after the body was written (the page's token, which the graph names and the
    /// jar keeps) is read from the jar in what runs, where the body had kept the walk's value as its own text.
    #[test]
    fn a_header_moved_to_the_jar_is_read_from_the_jar() {
        let items = serde_json::json!({ "items": [{ "name": "red lamp" }] });
        let walked = a_hole(Place::Header("authorization".into()), Expr::text("Bearer tok_5f4e3d2c1b0a"));
        let stored = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), written_twice()), walked], &items)]);
        let graph = the_graph(vec![graph_step_at(0, "/api/search?q={q}", serde_json::json!([query_input("q", "q", "red lamp"), { "loc": { "in": "header", "key": "authorization" }, "class": "minted", "name": "authorization" }]), &items)]);
        let laid = overlay(&graph, Some(&stored));
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), jar: true, ..Kept::default() };
        crate::replay::replay_body(&laid.body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        assert!(site.sent[0].contains(r#""authorization", "held-authorization""#) && !site.sent[0].contains("tok_5f4e3d2c1b0a"), "{}", site.sent[0]);
        assert_eq!(sent_query(&site.sent[0], "q").as_deref(), Some("red%2Blamp"));
    }

    /// A secret the walk saw (a token, a session cookie) is kept in the site's jar, not in the body: at call time it is
    /// filled back in from the jar where the walk had it (a header, a cookie, a query), and the answer handed back to
    /// the caller carries no copy of it.
    #[test]
    fn a_secret_the_jar_holds_is_filled_in_where_the_walk_had_it_and_not_handed_back() {
        let items = serde_json::json!({ "items": [{ "name": "lamp" }] });
        let holes = vec![
            a_hole(Place::Query("q".into()), written_twice()),
            a_hole(Place::Header("authorization".into()), Expr::Cookie { name: "authorization".into(), here: false }),
            a_hole(Place::Cookie("sid".into()), Expr::Cookie { name: "sid".into(), here: false }),
            a_hole(Place::Query("tk".into()), Expr::Cookie { name: "tk".into(), here: false }),
        ];
        let body = body_of(vec![script_step("x0", "/api/search", holes, &items)]);
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), jar: true, ..Kept::default() };
        let run = crate::replay::replay_body(&body, &asked("lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        let sent = &site.sent[0];
        assert!(sent.contains(r#""authorization", "held-authorization""#), "a header read from the jar: {sent}");
        assert!(sent.contains("sid=held-sid"), "a cookie read from the jar: {sent}");
        assert_eq!(sent_query(sent, "tk").as_deref(), Some("held-tk"), "a query read from the jar: {sent}");
        let answer = run.target.response_body.clone().unwrap_or_default();
        assert!(!answer.contains("held-"), "the answer carries no secret: {answer}");
        assert!(!format!("{:?}", run.target.response_headers).contains("held-"));
    }

    /// With nothing in the jar, a place the jar fills is left out of the request: no placeholder and no earlier value
    /// goes in its place.
    #[test]
    fn a_secret_the_jar_does_not_hold_is_left_out_not_made_up() {
        let items = serde_json::json!({ "items": [] });
        let holes = vec![
            a_hole(Place::Query("q".into()), written_twice()),
            a_hole(Place::Header("authorization".into()), Expr::Cookie { name: "authorization".into(), here: false }),
            a_hole(Place::Cookie("sid".into()), Expr::Cookie { name: "sid".into(), here: false }),
            a_hole(Place::Query("tk".into()), Expr::Cookie { name: "tk".into(), here: false }),
        ];
        let body = body_of(vec![script_step("x0", "/api/search", holes, &items)]);
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), jar: false, ..Kept::default() };
        crate::replay::replay_body(&body, &asked("lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        let sent = &site.sent[0];
        assert!(!sent.contains("held-") && !sent.contains("authorization") && !sent.contains("sid") && !sent.contains("tk="), "{sent}");
        assert_eq!(sent_query(sent, "q").as_deref(), Some("lamp"), "what the caller asked is still sent");
    }

    /// A word the page writes one way and then another (a plus for each space, then the whole percent-encoded, as a
    /// search box hands its word to an address that encodes it again) is sent written so. No graph says such a
    /// value, and the body runs all the same.
    #[test]
    fn a_body_sends_a_value_written_one_way_after_another_as_written() {
        let items = serde_json::json!({"items": [{"name": "red lamp"}]});
        let twice = Expr::Written { of: Box::new(Expr::Written { of: Box::new(Expr::Slot { name: "q".into(), or: None, optional: false }), how: route::How::Plus }), how: route::How::Percent };
        let body = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), twice)], &items)]);
        assert!(to_graph(&body).is_err(), "a graph says no value written twice over");
        let mut site = Kept { replies: HashMap::from([("/api/search".to_string(), items.to_string())]), ..Kept::default() };
        let called = crate::replay::replay_body(&body, &asked("red lamp"), &mut site).unwrap_or_else(|e| panic!("{e}"));
        let sent: url::Url = called.steps[0].0.parse().unwrap();
        assert_eq!(sent.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned()).as_deref(), Some("red%2Blamp"));
        assert_eq!(called.rungs, vec![crate::rung::Rung::Walk]);
    }

    /// A value picked from an earlier answer's list is the value of the item that fits the caller's word: asked for
    /// another word, another item's.
    #[test]
    fn a_body_sends_the_value_of_the_item_its_pick_finds() {
        let list = serde_json::json!({"items": [{"name": "desk", "id": "d1"}, {"name": "lamp", "id": "l2"}]});
        let item = serde_json::json!({"item": {"id": "l2"}});
        let pick = Expr::Pick { step: "x0".into(), list: "/items".into(), fits: route::Fits::Equals { at: "/name".into(), is: Box::new(Expr::Slot { name: "q".into(), or: None, optional: false }) }, take: "/id".into() };
        let body = body_of(vec![script_step("x0", "/api/list", vec![], &list), script_step("x1", "/api/item", vec![a_hole(Place::Query("id".into()), pick)], &item)]);
        assert!(to_graph(&body).is_err(), "a graph says no pick");
        for (word, id) in [("lamp", "l2"), ("desk", "d1")] {
            let mut site = Kept { replies: HashMap::from([("/api/list".to_string(), list.to_string()), ("/api/item".to_string(), item.to_string())]), ..Kept::default() };
            let called = crate::replay::replay_body(&body, &asked(word), &mut site).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(called.steps.len(), 2);
            assert!(called.steps[1].0.ends_with(&format!("/api/item?id={id}")), "{word}: {}", called.steps[1].0);
        }
        // A word no item fits finds nothing to send, and says so as replay says a value an answer did not hold.
        let mut site = Kept { replies: HashMap::from([("/api/list".to_string(), list.to_string())]), ..Kept::default() };
        assert!(matches!(crate::replay::replay_body(&body, &asked("chair"), &mut site), Err(ReplayError::SourceMissing { step: 2, .. })));
    }

    /// A step nothing after it reads is stepped past by a body as by the graph it says: one the page sent by itself as
    /// it loaded, and one whose value an earlier answer did not hand over. The same requests go out either way.
    #[test]
    fn a_step_nothing_reads_is_stepped_past_by_a_body_as_by_its_graph() {
        let items = serde_json::json!({"items": [{"name": "lamp"}]});
        let mut banner = script_step("x0", "/api/banner", vec![], &serde_json::json!({"text": "sale"}));
        banner.on_load = true;
        let token = script_step("x1", "/api/session", vec![], &serde_json::json!({"token": "t"}));
        let reads = a_hole(Place::Header("x-token".into()), Expr::Read { step: "x1".into(), at: route::At::Json { pointer: "/token".into() } });
        let unread = script_step("x2", "/api/track", vec![reads], &serde_json::json!({"ok": true}));
        let search = script_step("x3", "/api/search", vec![a_hole(Place::Query("q".into()), Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false })], &items);
        let body = body_of(vec![banner, token, unread, search]);
        let graph = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        // The session's answer holds no token: the track step has nothing to send, and nothing after reads it.
        let replies = HashMap::from([("/api/session".to_string(), "{}".to_string()), ("/api/search".to_string(), items.to_string())]);
        let mut by_body = Kept { replies: replies.clone(), ..Kept::default() };
        let mut by_graph = Kept { replies, ..Kept::default() };
        let called = crate::replay::replay_body(&body, &asked("desk"), &mut by_body).unwrap_or_else(|e| panic!("{e}"));
        crate::replay::replay(&graph, &asked("desk"), &mut by_graph).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(by_body.sent, by_graph.sent);
        let paths: Vec<String> = called.steps.iter().map(|(u, _)| url::Url::parse(u).unwrap().path().to_string()).collect();
        assert_eq!(paths, ["/api/session", "/api/search"]);
    }

    /// A value an earlier answer was to hand over and did not stops the call where replay stops it, with replay's
    /// own error: the step, its address, the place.
    #[test]
    fn a_reply_value_a_body_does_not_find_fails_as_replay_fails() {
        let token = script_step("x0", "/api/session", vec![], &serde_json::json!({"token": "t"}));
        let reads = a_hole(Place::Header("x-token".into()), Expr::Read { step: "x0".into(), at: route::At::Json { pointer: "/token".into() } });
        let search = script_step("x1", "/api/search", vec![reads, a_hole(Place::Query("q".into()), Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false })], &serde_json::json!({"items": []}));
        let body = body_of(vec![token, search]);
        let graph = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        let ours = crate::replay::replay_body(&body, &asked("desk"), &mut Kept::default()).map(|_| ()).unwrap_err();
        let theirs = crate::replay::replay(&graph, &asked("desk"), &mut Kept::default()).map(|_| ()).unwrap_err();
        assert!(matches!(&ours, ReplayError::SourceMissing { step: 2, loc: Loc::Header(name), .. } if name == "x-token"), "{ours}");
        assert_eq!(ours.to_string(), theirs.to_string());
    }

    /// A transport that keeps the address of every request it is asked for.
    #[derive(Default)]
    struct Asked(Vec<url::Url>);
    impl Fetch for Asked {
        fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            self.0.push(req.url.clone());
            Empty { jar: false }.fetch(req)
        }
        fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
            self.fetch(req)
        }
    }

    /// A session cookie the page's code wrote into a longer value (a visitor id inside a JSON parameter) is the
    /// caller's own on every call: the jar's cookie where the walker's stood, and nothing there where the jar holds none,
    /// whichever builder sends. The body says it as the text around the cookie, and says it back as the graph's own.
    #[test]
    fn a_cookie_written_into_a_value_is_the_callers_own_whichever_builder_sends() {
        struct Jarred(Option<String>, Vec<url::Url>);
        impl Fetch for Jarred {
            fn fetch(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                self.1.push(req.url.clone());
                Empty { jar: false }.fetch(req)
            }
            fn fetch_unredirected(&mut self, req: &Request) -> Result<Exchange, ReplayError> {
                self.fetch(req)
            }
            fn minted(&self, name: &str) -> Option<String> {
                self.0.clone().filter(|_| name == "cna")
            }
        }
        let mut graph = one_call();
        let step = graph.steps.last_mut().unwrap();
        step.url = format!("{}&data={{data}}", step.url);
        let template = format!(r#"{{"anonymous_id":"{}","scene":"home"}}"#, crate::graph::COOKIE_IN);
        step.fields.push(crate::graph::Field { description: None, loc: Loc::Query("data".into()), class: Class::CookieIn { template: template.clone(), name: "cna".into() } });
        let body = from_graph(&graph, "shop.example");
        let way = &body.steps[0].holes.iter().find(|h| h.at == route::Place::Query("data".into())).unwrap().ways[0].expr;
        let cookie = Expr::Else { of: Box::new(Expr::Cookie { name: "cna".into(), here: false }), or: String::new() };
        assert_eq!(way, &Expr::Join { parts: vec![Expr::text(r#"{"anonymous_id":""#), cookie, Expr::text(r#"","scene":"home"}"#)], with: String::new() });
        let sent = |jar: Option<&str>, fill_body: bool| {
            let mut asked = Jarred(jar.map(String::from), Vec::new());
            let _ = crate::replay::replay_by(&graph, &HashMap::from([("q".to_string(), "desk".to_string())]), &mut asked, fill_body);
            asked.1.iter().find(|u| u.path() == "/api/search").and_then(|u| u.query_pairs().find(|(k, _)| k == "data").map(|(_, v)| v.into_owned())).expect("the call sends its data")
        };
        for fill_body in [false, true] {
            assert_eq!(sent(Some("CALLERS0wnId+/9"), fill_body), r#"{"anonymous_id":"CALLERS0wnId+/9","scene":"home"}"#, "the caller's own");
            assert_eq!(sent(None, fill_body), r#"{"anonymous_id":"","scene":"home"}"#, "nothing where the jar holds none");
        }
        let back = to_graph(&body).unwrap();
        assert_eq!(back.steps[0].fields.iter().find(|f| f.loc == Loc::Query("data".into())).map(|f| f.class.clone()), Some(Class::CookieIn { template, name: "cna".into() }), "said back as the graph's own");
    }

    /// A caller's word that the walked value already says somewhere else (a key of the JSON it rides in) is still
    /// written where the walk's word stood: asked for `query`, the call searches for `query`, and not for the
    /// walk's word again. The replay and the body's filler agree on it, as on every request.
    #[test]
    fn a_callers_word_the_walked_value_says_elsewhere_is_still_written_where_the_walks_stood() {
        let variables = r#"{"query":"gaza","start":1}"#;
        let page = Exchange { url: "https://www.news.example/search/gaza".parse().unwrap(), response_body: Some("<html></html>".into()), response_mime: "text/html".into(), resource_type: Some("Document".into()), ..searched("https://www.news.example/") };
        let call = searched(&format!("https://www.news.example/graphql?operationName=SearchQuery&variables={}", url::form_urlencoded::byte_serialize(variables.as_bytes()).collect::<String>()));
        let graph = crate::graph::build(&[crate::trace::Trace { exchanges: vec![page, call], inputs: vec![crate::trace::Input::new("q", "gaza")] }], |e| e.url.path() == "/graphql").unwrap();
        assert!(graph.steps.last().unwrap().held.iter().any(|h| h.input == "q" && h.sits == "gaza"), "the word rides inside the JSON: {:?}", graph.steps.last().unwrap().held);
        let sent = |word: &str| {
            let mut asked = Asked::default();
            let _ = crate::replay::replay(&graph, &HashMap::from([("q".to_string(), word.to_string())]), &mut asked);
            let call = asked.0.iter().find(|u| u.path() == "/graphql").expect("the call was made").clone();
            call.query_pairs().find(|(k, _)| k == "variables").map(|(_, v)| v.into_owned()).unwrap_or_default()
        };
        assert_eq!(sent("syria"), r#"{"query":"syria","start":1}"#);
        assert_eq!(sent("query"), r#"{"query":"query","start":1}"#, "a word the walked value says as its own key");
        assert_eq!(sent("start"), r#"{"query":"start","start":1}"#);
    }

    /// An id the page draws at random on each visit (written as a UUID is) is made up afresh for every call, and the
    /// same in every step of one call, whichever builder sends: a graph says it as a fresh id of no clock, and the
    /// body as the same.
    #[test]
    fn an_id_drawn_at_random_is_made_up_afresh_by_the_body_as_by_the_graph() {
        let mut graph = one_call();
        let step = graph.steps.last_mut().unwrap();
        let walked = "080dbce1-3f6b-4a45-b181-2c6c26f285ca";
        step.url = format!("{}&sessionId={{query[sessionId]}}", step.url);
        step.fields.push(crate::graph::Field { description: None, loc: Loc::Query("sessionId".into()), class: Class::Fresh { value: walked.into(), id: walked.into(), clock: crate::fresh::Clock::Random } });
        let body = from_graph(&graph, "shop.example");
        let way = &body.steps[0].holes.iter().find(|h| h.at == route::Place::Query("sessionId".into())).unwrap().ways[0].expr;
        assert_eq!(way, &Expr::Join { parts: vec![Expr::Fresh { id: walked.into(), clock: route::Clock::Random }], with: String::new() });
        let sent = |fill_body: bool| {
            let mut asked = Asked::default();
            let _ = crate::replay::replay_by(&graph, &HashMap::from([("q".to_string(), "desk".to_string())]), &mut asked, fill_body);
            asked.0.iter().find(|u| u.path() == "/api/search").and_then(|u| u.query_pairs().find(|(k, _)| k == "sessionId").map(|(_, v)| v.into_owned())).expect("the call sends an id")
        };
        for fill_body in [false, true] {
            let id = sent(fill_body);
            assert!(crate::fresh::a_random_id(&id) && id != walked, "a new id drawn for the call, not the walk's: {id}");
        }
        assert_eq!(to_graph(&body).map(|g| g.steps[0].fields.iter().any(|f| matches!(f.class, Class::Fresh { clock: crate::fresh::Clock::Random, .. }))).ok(), Some(true), "said back as the graph's own");
        // Inside a longer value, as a graph's fresh id is when the page wraps it: said as a join, said back the same.
        let step = graph.steps.last_mut().unwrap();
        step.fields.retain(|f| f.loc != Loc::Query("sessionId".into()));
        step.fields.push(crate::graph::Field { description: None, loc: Loc::Query("sessionId".into()), class: Class::Fresh { value: format!("s:{walked}:web"), id: walked.into(), clock: crate::fresh::Clock::Random } });
        let back = to_graph(&from_graph(&graph, "shop.example")).expect("a fresh id in a longer value is said back");
        let field = back.steps[0].fields.iter().find(|f| f.loc == Loc::Query("sessionId".into())).unwrap();
        assert_eq!(field.class, Class::Fresh { value: format!("s:{walked}:web"), id: walked.into(), clock: crate::fresh::Clock::Random });
    }

    /// The comparison is live in this crate's tests: a replay here is a request the filler was held to.
    #[test]
    fn a_replay_in_this_crates_tests_is_held_to_the_filler() {
        let graph = one_call();
        let before = HELD.with(|held| held.get());
        let inputs = HashMap::from([("q".to_string(), "desk".to_string())]);
        let _ = crate::replay::replay(&graph, &inputs, &mut Empty { jar: false });
        assert_eq!(HELD.with(|held| held.get()).0, before.0 + 1);
    }

    /// And a difference fails the test it shows in.
    #[test]
    #[should_panic(expected = "differ at GET")]
    fn a_request_the_filler_builds_otherwise_fails_the_test() {
        let graph = one_call();
        let step = &graph.steps[0];
        let theirs = Request { method: "GET".into(), url: "https://shop.example/api/search?q=desk&n=10".parse().unwrap(), exchange: 0, headers: vec![], body: None };
        let ours = route::Built { method: "GET".into(), url: "https://shop.example/api/search?q=lamp&n=10".parse().unwrap(), headers: vec![], body: None, made: vec![], ways: Vec::new() };
        held_alike(step, &Ok(ours), Ok((&theirs, crate::rung::Rung::Walk)));
    }

    /// A graph said as a body and read back is the same body, and names what the graph names.
    #[test]
    fn a_graph_as_a_body_asks_for_what_the_graph_asks_for() {
        let body = from_graph(&one_call(), "shop.example");
        assert_eq!(body.refused(), None);
        assert_eq!(body.asked(), ["q"]);
        assert_eq!(body.slots[0].example.as_deref(), Some("lamp"));
        assert_eq!(body.answer.step, body.steps[0].id);
        let written = serde_json::to_string(&body).unwrap();
        assert_eq!(serde_json::from_str::<route::Route>(&written).unwrap(), body);
    }

    /// A world a test fills a body in: the caller's values, the jar, the replies so far by step, and a clock that
    /// reads the same for a stamp and for a fresh id, so the two can be held to each other.
    pub(crate) struct Hand<'a> {
        pub slots: HashMap<String, String>,
        pub jar: HashMap<String, String>,
        pub replies: HashMap<String, &'a Exchange>,
        pub now: u64,
    }
    impl route::World for Hand<'_> {
        fn slot(&self, name: &str) -> Option<String> {
            self.slots.get(name).cloned()
        }
        fn cookie(&self, name: &str) -> Option<String> {
            self.jar.get(name).cloned()
        }
        fn read(&self, step: &str, at: &route::At) -> Option<String> {
            crate::provenance::extract(self.replies.get(step)?, &at_back(at))
        }
        fn list(&self, step: &str, pointer: &str) -> Option<Vec<serde_json::Value>> {
            self.replies.get(step)?.own_json()?.pointer(pointer)?.as_array().cloned()
        }
        fn answered(&self, step: &str) -> bool {
            self.replies.contains_key(step)
        }
        fn fresh(&mut self, _: &str, clock: route::Clock) -> String {
            match clock {
                route::Clock::Millis => self.now.to_string(),
                route::Clock::Seconds => (self.now / 1000).to_string(),
                route::Clock::Random => "080dbce1-3f6b-4a45-b181-2c6c26f285ca".to_string(),
            }
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn digits(&mut self, n: usize) -> String {
            "0".repeat(n)
        }
        fn file(&self, _: &str, _: route::FileFact) -> Result<String, String> {
            Err("no files".into())
        }
        fn same_site(&self, a: &str, b: &str) -> bool {
            let site = |origin: &str| url::Url::parse(origin).ok().and_then(|u| u.host_str().map(crate::identity::site_of));
            site(a).is_some() && site(a) == site(b)
        }
    }

    /// The steps of `body` (up to `upto` of them) that fill otherwise than the same step of the body `graph` says
    /// (`from_graph`), in `world`: each with both requests, or the reasons they could not be built.
    pub(crate) fn differs(body: &route::Route, graph: &Graph, world: &mut Hand, upto: usize) -> Vec<String> {
        let back = from_graph(graph, &body.site);
        if back.steps.len() != body.steps.len() {
            return vec![format!("{} steps against {}", back.steps.len(), body.steps.len())];
        }
        let mut out = Vec::new();
        for (ours, theirs) in body.steps.iter().zip(&back.steps).take(upto) {
            let (a, b) = (route::request(ours, world), route::request(theirs, world));
            if a != b {
                out.push(format!("step {}: {a:?} against {b:?}", ours.id));
            }
        }
        out
    }

    /// Each step of `body` and of the body its graph says (`from_graph(to_graph(body))`), filled in each world: the
    /// same request, or the same reason it cannot be built.
    pub(crate) fn fills_alike(body: &route::Route, worlds: &mut [Hand]) {
        let graph = to_graph(body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        for world in worlds.iter_mut() {
            let differ = differs(body, &graph, world, usize::MAX);
            assert!(differ.is_empty(), "for {:?}: {differ:?}", world.slots);
        }
    }

    /// Two walks of a page whose search the lab learns with every kind of way it writes: a read of an earlier reply,
    /// the word in the path, the query, the body and a referer, written in capitals, packed and encoded, a piece of
    /// another value, a cookie and a value that is one, a reading of the clock, a fixed text and an open one.
    fn every_way(word: &str, token: &str, ms: &str, trace_id: &str, date: &str) -> crate::trace::Trace {
        use crate::lab::sighting::tests::{call, trace};
        let packed = Wrap::Base64.close(&format!(r#"{{"query":"{word}","rows":24}}"#));
        let address = url::Url::parse_with_params(&format!("https://shop.example/api/find/{word}/all"), &[("q", word), ("code", &word.to_uppercase()), ("date", date), ("size", "20"), ("_", ms), ("s", &packed)]).unwrap();
        let referer = format!("https://shop.example/search?q={word}&from=home");
        trace(vec![
            call("GET", "https://shop.example/api/session", &[], None, &format!(r#"{{"token":"{token}"}}"#)),
            call(
                "POST",
                address.as_str(),
                &[("x-token", token), ("x-trace-id", trace_id), ("referer", &referer), ("content-type", "application/json"), ("cookie", "csrf=9d8c7b6a5f4e; sid=s%3Aabc"), ("x-csrf-token", "9d8c7b6a5f4e")],
                Some(&format!(r#"{{"term":"{word}","page":1,"exact":false}}"#)),
                r#"{"items":[{"name":"one"}]}"#,
            ),
        ])
    }

    fn hand<'a>(word: &str, when: &str, replies: &[(&str, &'a Exchange)]) -> Hand<'a> {
        Hand {
            slots: HashMap::from([("q".to_string(), word.to_string()), ("when".to_string(), when.to_string())]),
            jar: HashMap::from([("csrf".to_string(), "9d8c7b6a5f4e".to_string()), ("sid".to_string(), "s%3Aabc".to_string())]),
            replies: replies.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            now: 1_794_398_400_000,
        }
    }

    /// A body the lab learns, said as a graph and back, fills as the body does, for each walk's values and for a word
    /// neither walk asked: every kind of way the lab writes has a class of a graph's field that means the same.
    #[test]
    fn a_learned_body_said_as_a_graph_fills_as_the_body_does() {
        use crate::lab::sighting::tests::walk;
        use crate::lab::{compile, synth::Lab};
        let (first, second) = (every_way("lamp", "tok_9f8e7d6c5b", "1794398399120", "7f3a9c21e5b84d06", "2027-03-09"), every_way("sofa", "tok_1a2b3c4d5e", "1794398401877", "c40e18b72a9d5f63", "2027-04-17"));
        let walks = [walk(&first, &[("q", "lamp"), ("when", "2027-03-09T20:30:00")]), walk(&second, &[("q", "sofa"), ("when", "2027-04-17T18:00:00")])];
        let body = compile::route(&Lab::new(&walks), 1, "shop.example").unwrap();
        let graph = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        // Each kind of way, as the class of field that means the same.
        let class = |loc: Loc| graph.steps[1].fields.iter().find(|f| f.loc == loc).map(|f| f.class.clone()).unwrap_or_else(|| panic!("no field at {loc:?}"));
        assert!(matches!(class(Loc::Path(2)), Class::Input { name, .. } if name == "q"));
        assert!(matches!(class(Loc::Json("/term".into())), Class::Input { .. }));
        assert!(matches!(class(Loc::Query("date".into())), Class::Piece { from: 0, len: 10, .. }));
        assert!(matches!(class(Loc::Query("_".into())), Class::Fresh { clock: crate::fresh::Clock::Millis, .. }));
        assert!(matches!(class(Loc::Query("size".into())), Class::Constant { value, .. } if value == "20"));
        assert!(matches!(class(Loc::Header("x-token".into())), Class::Derived { origin } if origin.exchange == 0));
        assert!(matches!(class(Loc::Header("x-trace-id".into())), Class::Unconfirmed { .. }));
        assert!(matches!(class(Loc::Header("x-csrf-token".into())), Class::Minted { name } if name == "csrf"));
        assert!(matches!(class(Loc::Cookie("sid".into())), Class::Minted { .. }));
        let held: Vec<(Loc, Written, Option<Wrap>)> = graph.steps[1].held.iter().map(|h| (h.loc.clone(), h.written, h.inside)).collect();
        assert!(held.contains(&(Loc::Query("code".into()), Written::Upper, None)), "{held:?}");
        assert!(held.contains(&(Loc::Query("s".into()), Written::Plain, Some(Wrap::Base64))), "{held:?}");
        assert!(held.contains(&(Loc::Header("referer".into()), Written::Plain, None)), "{held:?}");
        assert!(graph.provisional, "an open place is an unconfirmed field");
        assert_eq!(graph.page_origin.as_deref(), Some("https://shop.example"));
        let (one, two) = (&first.exchanges[0], &second.exchanges[0]);
        fills_alike(&body, &mut [hand("lamp", "2027-03-09T20:30:00", &[("x0", one)]), hand("sofa", "2027-04-17T18:00:00", &[("x0", two)]), hand("chair", "2027-05-01T12:00:00", &[("x0", two)])]);
        // A step that cannot be built cannot be built either way, for the same reason.
        fills_alike(&body, &mut [hand("lamp", "2027", &[("x0", one)]), hand("lamp", "2027-03-09T20:30:00", &[])]);
    }

    /// A digest over parts of the request is a graph's recipe, and fills as the body's expression does.
    #[test]
    fn a_digest_said_as_a_recipe_fills_as_the_body_does() {
        use crate::lab::sighting::tests::{trace, walk};
        use crate::lab::synth::tests::signed;
        use crate::lab::{compile, synth::Lab};
        let (first, second) = (trace(vec![signed("lamps", "1794398399120", "Desk lamp")]), trace(vec![signed("kettles", "1794398401877", "Steel kettle")]));
        let walks = [walk(&first, &[("q", "lamps")]), walk(&second, &[("q", "kettles")])];
        let body = compile::route(&Lab::new(&walks), 0, "shop.example").unwrap();
        let graph = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        assert!(graph.steps[0].fields.iter().any(|f| f.loc == Loc::Query("sign".into()) && matches!(&f.class, Class::Recipe { recipe } if recipe.parts.len() == 4)));
        let jar = HashMap::from([("_tk".to_string(), "5f3a9c21e4d7b8a6_1794402700000".to_string())]);
        let world = |word: &str| Hand { slots: HashMap::from([("q".to_string(), word.to_string())]), jar: jar.clone(), replies: HashMap::new(), now: 1_794_402_699_999 };
        fills_alike(&body, &mut [world("lamps"), world("kettles"), world("sofas")]);
    }

    /// A page the browser went to, answered by the state it embeds, is said as a graph that asks it for as a page:
    /// marked `visited`, though its reply holds JSON. Said back as a body it is still asked for as a page, and it
    /// fills as the body does; with the mark gone, the same graph would ask it as a script's call.
    #[test]
    fn a_page_the_browser_went_to_is_said_as_a_graph_that_asks_it_for_as_a_page() {
        let page = route::Step {
            id: "x0".into(),
            method: "GET".into(),
            url: "https://www.stays.example/searchresults.html".into(),
            holes: vec![route::Hole { at: Place::Query("ss".into()), ways: vec![Way { rung: 0, expr: Expr::Slot { name: "ss".into(), or: Some("Lisbon".into()), optional: false } }], over: false, open: false }],
            body: None,
            expect: 200,
            script: None,
            page: false,
            writes: false,
            on_load: false,
            sets_cookie: false,
            lifetime: None,
            shape: Some(serde_json::json!({ "results": [{ "name": "string" }] })),
        };
        let body = route::Route { v: route::VERSION, tests: Vec::new(), plan: None, meaning: Default::default(), site: "stays.example".into(), slots: vec![], steps: vec![page], answer: route::Answer { step: "x0".into(), page: false, decode: None } };
        let graph = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        assert_eq!(graph.visited, [0]);
        assert!(graph.asks_as_a_page(&graph.steps[0]));
        assert_eq!(from_graph(&graph, "stays.example").steps[0].script, None);
        let world = |city: &str| Hand { slots: HashMap::from([("ss".to_string(), city.to_string())]), jar: HashMap::new(), replies: HashMap::new(), now: 0 };
        fills_alike(&body, &mut [world("Lisbon"), world("Porto")]);
        let unmarked = Graph { visited: Vec::new(), ..graph };
        assert!(!unmarked.asks_as_a_page(&unmarked.steps[0]), "unmarked, a step whose reply holds JSON is a script's call");
    }

    /// A step the page sent by itself as it loaded only asks, though its address says nothing of asking: the body
    /// keeps that it was, and whether its answer set a cookie, and the graph said back from the body is read by the
    /// ledger's rule as the first was.
    #[test]
    fn a_step_the_page_sent_as_it_loaded_reads_the_same_to_the_ledger_both_ways() {
        let graph = |sets_cookie: bool| -> Graph {
            serde_json::from_value(serde_json::json!({ "provisional": false, "steps": [{ "exchange": 13, "method": "POST", "status": 200, "url": "https://shop.example/sch/ajax/images", "needs_browser": false, "response_shape": { "items": "array" }, "on_load": true, "sets_cookie": sets_cookie, "body": { "kind": "json", "template": { "size": 20 }, "types": {} }, "fields": [] }] })).unwrap()
        };
        let first = graph(false);
        assert!(!crate::ledger::writes(&first.steps[0]), "sent as the page loaded, it only asks");
        let body = from_graph(&first, "shop.example");
        assert_eq!((body.steps[0].on_load, body.steps[0].writes), (true, false));
        let back = to_graph(&body).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        assert!(back.steps[0].on_load && !crate::ledger::writes(&back.steps[0]), "read by the ledger as the first graph was");
        // One whose answer set a cookie may write, and its body keeps that it did: said back, it is still one.
        let cookie = graph(true);
        assert!(crate::ledger::writes(&cookie.steps[0]));
        let back = to_graph(&from_graph(&cookie, "shop.example")).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        assert!(back.steps[0].sets_cookie && crate::ledger::writes(&back.steps[0]));
    }

    /// A classifier's graph marks no page as gone to: its steps are asked as they always were, and the graph it
    /// writes is the same bytes, with no mark in them.
    #[test]
    fn a_classifiers_step_is_asked_as_it_was() {
        let graph = one_call();
        assert!(graph.visited.is_empty());
        assert!(!serde_json::to_string(&graph).unwrap().contains("visited"));
        assert_eq!(graph.asks_as_a_page(&graph.steps[0]), graph.steps[0].reads_page || graph.steps[0].response_shape.is_none());
    }

    /// Where a body says something a graph cannot, the graph is not written and the place and the reason are said:
    /// two ways that are not a fallback a graph applies, a word a graph would also put where the body keeps the
    /// walk's text, a way no class means, a word the caller may leave out of a longer value, a read a graph falls
    /// back from where the body stops, a page answered by the state it embeds, and an answer that is not the last step.
    #[test]
    fn a_body_a_graph_cannot_say_is_refused_with_the_place_and_why() {
        let slot = |or: &str| Expr::Slot { name: "q".into(), or: Some(or.into()), optional: false };
        let hole = |at: Place, ways: Vec<Expr>| route::Hole { at, ways: ways.into_iter().map(|expr| Way { rung: 0, expr }).collect(), over: false, open: false };
        let step = |id: &str, holes: Vec<route::Hole>| route::Step { id: id.into(), method: "GET".into(), url: "https://shop.example/api/search".into(), holes, body: None, expect: 200, script: Some(route::Caller { origin: None }), page: false, writes: false, on_load: false, sets_cookie: false, lifetime: None, shape: Some(serde_json::json!({"items": "array"})) };
        let body = |steps: Vec<route::Step>| route::Route { v: route::VERSION, tests: Vec::new(), plan: None, meaning: Default::default(), site: "shop.example".into(), slots: vec![], answer: route::Answer { step: steps.last().map(|s| s.id.clone()).unwrap_or_default(), page: false, decode: None }, steps };
        let why = |b: route::Route| to_graph(&b).map(|_| ()).unwrap_err();
        let at = |e: Unsaid| (e.at, e.why);
        let q = || Place::Query("q".into());
        assert_eq!(at(why(body(vec![step("x1", vec![hole(q(), vec![slot("lamp"), Expr::text("lamp")])])]))), (Some(q()), "a graph's field fills this place another way than the body does"));
        let twice = Expr::Join { parts: vec![Expr::text("lamp: "), slot("lamp")], with: String::new() };
        assert_eq!(at(why(body(vec![step("x1", vec![hole(q(), vec![twice])])]))).1, "the caller's word, as the walk wrote it, stands elsewhere in the value too, and a graph would put the new word there as well");
        assert_eq!(at(why(body(vec![step("x1", vec![hole(q(), vec![Expr::Stored { area: route::expr::Area::Local, key: "k".into() }])])]))).1, "no class of a graph's field fills a place this way");
        let optional = Expr::Join { parts: vec![Expr::text("in:"), Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: true }], with: String::new() };
        assert_eq!(at(why(body(vec![step("x1", vec![hole(q(), vec![optional])])]))).1, "a word the caller may leave out of a longer value is sent with the walk's word by a graph");
        // A leaf of a JSON body read from a reply: a graph sends its template's null when the reply lacks it, and the
        // body stops.
        let read = Expr::Read { step: "x0".into(), at: route::At::Json { pointer: "/token".into() } };
        let mut with_body = step("x1", vec![hole(Place::Json("/token".into()), vec![read])]);
        with_body.body = Some(route::Form::Json { template: serde_json::json!({"token": null}), types: [("/token".to_string(), "string".to_string())].into(), follows: vec![] });
        let refused = why(body(vec![step("x0", vec![]), with_body]));
        assert_eq!((refused.step.as_deref(), refused.why), (Some("x1"), "a graph's field fills this place another way than the body does"), "{refused}");
        // A script's call whose reply holds no JSON: a graph asks such a step for as a page.
        let mut bare = step("x1", vec![]);
        bare.shape = None;
        assert_eq!(why(body(vec![bare])).why, "a graph asks a step whose reply holds no JSON for as a page, and this body asks it as a script's call");
        let mut last_is_not = body(vec![step("x1", vec![]), step("x2", vec![])]);
        last_is_not.answer.step = "x1".into();
        assert_eq!(why(last_is_not).why, "a graph's answer is its last step");
        // A POST to a cart may change what the site holds, by the ledger's rule, and this body says it does not.
        let mut writes = step("x1", vec![]);
        writes.method = "POST".into();
        writes.url = "https://shop.example/api/cart/items".into();
        assert_eq!(why(body(vec![writes])).why, "the ledger's rule says of the graph's step another thing than the body says of its own");
        let mut elsewhere = step("x2", vec![]);
        elsewhere.script = Some(route::Caller { origin: Some("https://other.example".into()) });
        assert_eq!(why(body(vec![step("x1", vec![]), elsewhere])).why, "a graph's scripts' calls go out from one page, and this body's from more");
    }

    /// A slot a graph names twice takes the first default it is given as its example, and a secret slot's example is
    /// never kept: the value a secret had is the caller's vault's and is in no body.
    #[test]
    fn a_slots_example_is_the_first_default_and_a_secrets_is_none() {
        let input = |key: &str, name: &str, secret: bool, default: Option<&str>| Field { description: None, loc: Loc::Query(key.into()), class: Class::Input { name: name.into(), secret, default: default.map(String::from), optional: false } };
        let graph = graph_with(
            vec![input("a", "q", false, None), input("b", "q", false, Some("lamp")), input("c", "q", false, Some("desk")), input("k", "key", false, Some("k-123")), input("k2", "key", true, None)],
            vec![],
        );
        let body = from_graph(&graph, "shop.example");
        let slot = |name: &str| body.slots.iter().find(|s| s.name == name).cloned().unwrap();
        assert_eq!(slot("q").example.as_deref(), Some("lamp"), "the first default found");
        assert!(slot("key").secret && slot("key").example.is_none(), "a slot any place holds secret keeps no example");
    }

    /// A body whose answer the site's own code unpacks is refused: a graph has no decoder for an answer.
    #[test]
    fn a_body_whose_answer_the_sites_code_unpacks_is_refused() {
        let mut decoded = body_of(vec![script_step("x0", "/api/search", vec![], &serde_json::json!({ "items": [] }))]);
        decoded.answer.decode = Some(route::Decode { source: "function decode(b) { return b; }".into(), evidence: None });
        assert_eq!(to_graph(&decoded).err().map(|e| e.why), Some("the site's own code unpacks the reply, and a graph has no decoder for an answer"));
    }

    /// A graph of two script steps of shop.example (a token, then a search), the search with these fields and
    /// held words.
    fn graph_with(fields: Vec<Field>, held: Vec<Held>) -> Graph {
        let mut graph = the_graph(vec![
            graph_step_at(0, "/api/token", serde_json::json!([]), &serde_json::json!({ "token": "t" })),
            graph_step_at(1, "/api/search", serde_json::json!([]), &serde_json::json!({ "items": [] })),
        ]);
        graph.steps[1].fields = fields;
        graph.steps[1].held = held;
        graph
    }

    /// A body one step of which (`x0`) is the search, and whose slot `q` is secret: the world `class_of` reads a hole in.
    fn secret_q_body() -> route::Route {
        let mut body = body_of(vec![script_step("x0", "/api/token", vec![], &serde_json::json!({ "token": "t" }))]);
        body.slots[0].secret = true;
        body
    }

    /// A body that cannot be said as a graph is refused with its words: the reason of the refusal.
    fn unsaid_why(body: &route::Route) -> &'static str {
        to_graph(body).map(|_| ()).unwrap_err().why
    }

    /// Why a body cannot be said as a graph reads as where, then what, then what the body says there, and a
    /// refusal that holds no step reads as its reason alone.
    #[test]
    fn a_refusal_reads_as_the_step_the_place_the_reason_and_what_the_body_says() {
        let at = |step: Option<&str>, place: Option<Place>, detail: &str| Unsaid { step: step.map(String::from), at: place, why: "a graph cannot say this", detail: detail.into() };
        assert_eq!(at(Some("x1"), Some(Place::Query("q".into())), "Stored").to_string(), "step x1, query q: a graph cannot say this (Stored)");
        assert_eq!(at(Some("x1"), None, "").to_string(), "step x1: a graph cannot say this");
        assert_eq!(at(None, None, "").to_string(), "a graph cannot say this");
        assert_eq!(at(None, Some(Place::Url), "two ids").to_string(), "a graph cannot say this (two ids)", "a place with no step is not said");
        let error: &dyn std::error::Error = &at(None, None, "");
        assert_eq!(error.to_string(), "a graph cannot say this");
    }

    /// A place of a body and the place of a graph's field are one thing said twice: each reads back as itself.
    #[test]
    fn a_place_and_the_graphs_loc_for_it_say_each_other() {
        let places = [Place::Path(2), Place::Query("q".into()), Place::Header("x-token".into()), Place::Cookie("sid".into()), Place::Json("/a/0".into()), Place::Form("name".into()), Place::Part("meta".into(), "/id".into()), Place::Url];
        for place in places {
            let loc = loc_of(&place);
            assert_eq!(place_of(&loc), place, "{loc:?}");
        }
        assert_eq!(loc_of(&Place::Part("meta".into(), String::new())), Loc::Part("meta".into(), String::new()));
        assert_eq!(loc_of(&Place::Form("name".into())), Loc::Form("name".into()));
        assert_eq!(loc_of(&Place::Url), Loc::Url);
    }

    /// How a word is written and how a longer value is wrapped read back as the graph's own words for them, each
    /// kind its own.
    #[test]
    fn a_way_of_writing_and_a_wrap_read_back_as_the_graphs_own() {
        for written in [Written::Plain, Written::Json, Written::Percent, Written::Plus, Written::Upper, Written::Lower, Written::Dashed] {
            assert_eq!(how_back(how_of(written)), written);
        }
        for wrap in [Wrap::Base64, Wrap::Base64NoPad, Wrap::Base64Url, Wrap::Base64UrlNoPad] {
            assert_eq!(wrap_back(wrap_of(wrap)), wrap);
        }
    }

    /// A digest said as a body and read back is the recipe it was, whatever digest and whatever joins it; an
    /// expression whose parts no recipe holds is none.
    #[test]
    fn a_recipe_said_as_a_body_is_read_back_as_the_same_recipe() {
        let parts = vec![
            Part::Path,
            Part::Method,
            Part::Body,
            Part::Cookie { name: "GUID".into() },
            Part::Constant { value: "salt".into() },
            Part::Fresh { template: "{ms}-{d7}".into() },
            Part::Query { key: "t".into() },
            Part::Header { name: "x-client".into() },
            Part::CookiePiece { name: "token".into(), separator: "_".into(), index: 1 },
        ];
        for algo in [Algo::Md5, Algo::Sha1, Algo::Sha256] {
            let recipe = Recipe { algo, separator: "&".into(), parts: parts.clone() };
            let Expr::Hash { algo: said, of } = recipe_expr(&recipe) else { panic!("a recipe is a digest") };
            assert_eq!(recipe_of(said, &of), Some(recipe), "{algo:?}");
        }
        let slot = Expr::Slot { name: "q".into(), or: None, optional: false };
        let joined = |part: Expr| Expr::Join { parts: vec![Expr::Sent { part: route::Sent::Path }, part], with: ";".into() };
        assert_eq!(recipe_of(route::Algo::Md5, &Expr::text("lamp")), None, "a digest over a bare text is no recipe");
        assert_eq!(recipe_of(route::Algo::Sha1, &joined(slot.clone())), None, "the caller's word is no part of a recipe");
        let piece_of_path = Expr::Piece { of: Box::new(Expr::Sent { part: route::Sent::Path }), split: "/".into(), index: 0 };
        assert_eq!(recipe_of(route::Algo::Sha256, &joined(piece_of_path)), None, "only a cookie is cut in pieces");
        // A body that says such a digest is refused with the digest in its detail.
        let hash = Expr::Hash { algo: route::Algo::Md5, of: Box::new(joined(slot)) };
        let body = body_of(vec![script_step("x0", "/api/search", vec![a_hole(Place::Query("sign".into()), hash)], &serde_json::json!({ "items": [] }))]);
        let refused = to_graph(&body).map(|_| ()).unwrap_err();
        assert_eq!((refused.why, refused.at), ("a digest over what no recipe's part means", Some(Place::Query("sign".into()))));
    }

    /// The text around one made-up id is said as one fresh id of its clock, with the id in it as often as the walk's
    /// text had it; two ids, or a part that is neither text nor an id, are none.
    #[test]
    fn a_value_around_one_made_up_id_is_one_fresh_id() {
        let fresh = |id: &str, clock: route::Clock| Expr::Fresh { id: id.into(), clock };
        for (clock, said) in [(route::Clock::Millis, crate::fresh::Clock::Millis), (route::Clock::Seconds, crate::fresh::Clock::Seconds), (route::Clock::Random, crate::fresh::Clock::Random)] {
            let parts = [Expr::text("a-"), fresh("id1", clock), Expr::text("-b-"), fresh("id1", clock)];
            assert_eq!(fresh_in_text(&parts), Some(("a-id1-b-id1".to_string(), "id1".to_string(), said)));
        }
        assert_eq!(fresh_in_text(&[fresh("one", route::Clock::Millis), fresh("two", route::Clock::Millis)]), None, "two ids");
        assert_eq!(fresh_in_text(&[Expr::text("only text")]), None, "no id");
        assert_eq!(fresh_in_text(&[fresh("one", route::Clock::Millis), Expr::Slot { name: "q".into(), or: None, optional: false }]), None, "a part that is the caller's");
    }

    /// Each class of a graph's field, said as a body and said back, is the field it was: the same place, the same
    /// class, every word held in a longer value as it sat there.
    #[test]
    fn every_class_of_field_a_graph_holds_is_said_back_as_the_same_field() {
        let origin = |wrap: Option<(String, String)>| crate::provenance::Origin { exchange: 0, url: "https://shop.example/api/token".into(), at: At::Json { pointer: "/token".into() }, wrap };
        let evidence = crate::generated::Evidence { header: "x-sig".into(), sightings: 3, producer: None, proposed_by: "test".into(), evidence_hash: "h1".into(), exact: true, scripts: vec![] };
        let uuid = "080dbce1-3f6b-4a45-b181-2c6c26f285ca";
        let fresh = |id: &str, value: &str, clock| Class::Fresh { value: value.into(), id: id.into(), clock };
        let constant = |value: &str| Class::Constant { value: value.into(), origin: None };
        let packed = Wrap::Base64.close(r#"{"query":"lamp","rows":24}"#);
        let fields = vec![
            Field { description: None, loc: Loc::Query("q".into()), class: Class::Input { name: "q".into(), secret: false, default: Some("lamp".into()), optional: false } },
            Field { description: None, loc: Loc::Header("authorization".into()), class: Class::Derived { origin: origin(Some(("Bearer ".into(), String::new()))) } },
            Field { description: None, loc: Loc::Query("a".into()), class: fresh("1794398399120", "1794398399120", crate::fresh::Clock::Millis) },
            Field { description: None, loc: Loc::Query("b".into()), class: fresh("1794398399", "t=1794398399&", crate::fresh::Clock::Seconds) },
            Field { description: None, loc: Loc::Query("c".into()), class: fresh(uuid, uuid, crate::fresh::Clock::Random) },
            Field { description: None, loc: Loc::Query("d".into()), class: Class::Generated { program: "function sign(ctx) { return 'x'; }".into(), evidence } },
            Field { description: None, loc: Loc::Query("e".into()), class: Class::File { name: "photo".into(), of: crate::upload::FileFact::Size } },
            Field { description: None, loc: Loc::Query("f".into()), class: Class::File { name: "photo".into(), of: crate::upload::FileFact::Name } },
            Field { description: None, loc: Loc::Query("g".into()), class: Class::Piece { input: "q".into(), from: 0, len: 3 } },
            Field { description: None, loc: Loc::Query("h".into()), class: constant("find red lamp, page 1") },
            Field { description: None, loc: Loc::Header("referer".into()), class: constant("https://shop.example/find?q=lamp") },
            Field { description: None, loc: Loc::Query("s".into()), class: constant(&packed) },
            Field { description: None, loc: Loc::Query("u".into()), class: Class::Unconfirmed { value: "once-seen".into() } },
        ];
        let sits = |loc: Loc, input: &str, text: &str, written, inside| Held { loc, input: input.into(), sits: text.into(), written, inside };
        let held = vec![
            sits(Loc::Query("h".into()), "q", "red lamp", Written::Plus, None),
            sits(Loc::Query("h".into()), "page", "1", Written::Percent, None),
            sits(Loc::Header("referer".into()), "q", "lamp", Written::Upper, None),
            sits(Loc::Query("s".into()), "q", "lamp", Written::Plain, Some(Wrap::Base64)),
        ];
        let graph = graph_with(fields, held);
        let back = to_graph(&from_graph(&graph, "shop.example")).unwrap_or_else(|unsaid| panic!("{unsaid}"));
        let said = |g: &Graph| serde_json::to_value(&g.steps[1].fields).unwrap();
        assert_eq!(said(&back), said(&graph));
        assert_eq!(back.steps[1].held, graph.steps[1].held, "each word held where it sat, as it was written");
        assert!(back.provisional, "an open place is an unconfirmed field");
        // Each class is a hole of the body the graph's own way says it, and the held words are laid over them.
        let body = from_graph(&graph, "shop.example");
        let hole = |at: &str| body.steps[1].holes.iter().find(|h| h.at == Place::Query(at.into())).unwrap().clone();
        assert!(matches!(hole("h").ways[0].expr, Expr::Swap { .. }) && hole("h").over);
        assert!(matches!(hole("d").ways[0].expr, Expr::Program { .. }) && hole("d").ways[0].rung == 2);
        assert_eq!(hole("e").ways[0].expr, Expr::File { slot: "photo".into(), fact: route::FileFact::Size });
        assert_eq!(body.slots.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["q"]);
    }

    /// Each kind of body a step sends is said as the body's own form and said back as it was: a JSON body with a word
    /// held in a leaf (the leaf keeps the walk's own text), a form's fields, a multipart form, an upload and a body
    /// no graph reads.
    #[test]
    fn each_kind_of_body_a_step_sends_is_said_back_as_it_was() {
        let part = |name: &str, text: Option<&str>, json: Option<serde_json::Value>, filename: Option<&str>, content_type: Option<&str>| crate::graph::PartTemplate {
            name: name.into(),
            filename: filename.map(String::from),
            content_type: content_type.map(String::from),
            text: text.map(String::from),
            json,
            types: json_types(),
        };
        fn json_types() -> std::collections::BTreeMap<String, String> {
            std::collections::BTreeMap::new()
        }
        let bodies = [
            Body::Json { template: serde_json::json!({ "q": "find lamp now", "n": null }), types: [("/n".to_string(), "number".to_string())].into() },
            Body::Form { fields: vec![("name".into(), None), ("kind".into(), Some("lamp".into()))] },
            Body::Multipart { boundary: "----b0und".into(), parts: vec![part("note", Some("hello"), None, None, None), part("meta", None, Some(serde_json::json!({ "id": null })), Some("m.json"), Some("application/json"))] },
            Body::Upload { input: "photo".into(), protocol: crate::upload::Protocol::Rupload { chunk: Some(1024) }, content_type: Some("image/png".into()) },
            Body::Upload { input: "clip".into(), protocol: crate::upload::Protocol::Single, content_type: None },
            Body::Other,
        ];
        for body in bodies {
            let (fields, held) = match &body {
                Body::Json { .. } => (
                    vec![Field { description: None, loc: Loc::Json("/q".into()), class: Class::Constant { value: "find lamp now".into(), origin: None } }],
                    vec![Held { loc: Loc::Json("/q".into()), input: "q".into(), sits: "lamp".into(), written: Written::Plain, inside: None }],
                ),
                _ => (vec![], vec![]),
            };
            let mut graph = graph_with(fields, held);
            graph.steps[1].body = Some(body.clone());
            let back = to_graph(&from_graph(&graph, "shop.example")).unwrap_or_else(|unsaid| panic!("{unsaid}"));
            assert_eq!(serde_json::to_value(&back.steps[1].body).unwrap(), serde_json::to_value(&body).unwrap(), "{body:?}");
            assert_eq!(back.steps[1].held, graph.steps[1].held);
        }
    }

    /// A body whose form a graph cannot hold is refused with the reason: binary fields with no schema, an upload
    /// whose way of sending is none a graph reads, and a caller's word held in a part of a multipart form.
    #[test]
    fn a_form_a_graph_cannot_hold_is_refused_with_the_reason() {
        let items = serde_json::json!({ "items": [] });
        let with_form = |form: route::Form| {
            let mut step = script_step("x0", "/api/search", vec![a_hole(Place::Query("q".into()), Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false })], &items);
            step.body = Some(form);
            body_of(vec![step])
        };
        let wire = route::Form::Wire { codec: route::wire::Codec::Protobuf, template: serde_json::json!({ "1": null }) };
        assert_eq!(unsaid_why(&with_form(wire)), "a graph holds no binary body's fields");
        let upload = |protocol: serde_json::Value| route::Form::Upload { slot: "photo".into(), protocol, content_type: None };
        let refused = to_graph(&with_form(upload(serde_json::json!("sideways")))).map(|_| ()).unwrap_err();
        assert_eq!((refused.why, refused.step.as_deref()), ("an upload whose way of sending a graph does not read", Some("x0")));
        assert!(!refused.detail.is_empty(), "the reading's own error is said");
        assert!(to_graph(&with_form(upload(serde_json::json!({ "kind": "single" })))).is_ok());
        // A word held in a part of a multipart body.
        let mut graph = graph_with(
            vec![Field { description: None, loc: Loc::Part("note".into(), String::new()), class: Class::Constant { value: "a red lamp".into(), origin: None } }],
            vec![Held { loc: Loc::Part("note".into(), String::new()), input: "q".into(), sits: "lamp".into(), written: Written::Plain, inside: None }],
        );
        graph.steps[1].body = Some(Body::Multipart { boundary: "----b".into(), parts: vec![crate::graph::PartTemplate { name: "note".into(), filename: None, content_type: None, text: None, json: None, types: Default::default() }] });
        assert_eq!(unsaid_why(&from_graph(&graph, "shop.example")), "a graph holds no caller's word in a part of a multipart body");
    }

    /// A step a graph cannot be made of is refused: a step named other than by its place in the walk, a page's own
    /// step, a reply kept for a time, a body whose answer names no step, or whose version is not read.
    #[test]
    fn a_step_a_graph_is_not_made_of_is_refused_with_the_reason() {
        let items = serde_json::json!({ "items": [] });
        let step = |id: &str| script_step(id, "/api/search", vec![], &items);
        assert_eq!(unsaid_why(&body_of(vec![step("login")])), "a graph's step is a call of the walk, named by its place there");
        let mut page = step("x0");
        page.page = true;
        assert_eq!(unsaid_why(&body_of(vec![page])), "the page's own code makes this step, and a graph made from a body carries no page");
        // A step whose reply stays good for a time is a graph's too: its step keeps the lifetime (`Step::lifetime`).
        let mut kept = step("x0");
        kept.lifetime = Some(600);
        assert_eq!(to_graph(&body_of(vec![kept])).expect("a graph keeps a reply for a time").steps[0].lifetime, Some(600));
        assert_eq!(unsaid_why(&body_of(vec![])), "the body is refused", "an answer that names no step");
        let mut stale = body_of(vec![step("x0")]);
        stale.v = route::VERSION + 1;
        assert_eq!(unsaid_why(&stale), "the body is refused");
    }

    /// A hole's first way is read as the class of a graph's field that means it: the caller's value given whole is
    /// the input, a made-up id is the fresh id of its clock, and the secret a slot is stays on it.
    #[test]
    fn a_way_is_read_as_the_class_of_field_that_means_it() {
        let body = secret_q_body();
        let hole = a_hole(Place::Query("x".into()), Expr::text(""));
        let class = |expr: Expr| class_of(&body, &hole, &expr).map(|(class, held)| (class, held.len()));
        assert_eq!(class(Expr::Given { name: "q".into() }), Ok((Class::Input { name: "q".into(), secret: true, default: None, optional: false }, 0)));
        assert_eq!(class(Expr::Given { name: "other".into() }), Ok((Class::Input { name: "other".into(), secret: false, default: None, optional: false }, 0)));
        assert_eq!(class(Expr::Written { of: Box::new(Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: true }), how: route::How::Plain }), Ok((Class::Input { name: "q".into(), secret: true, default: Some("lamp".into()), optional: true }, 0)));
        for (clock, said) in [(route::Clock::Millis, crate::fresh::Clock::Millis), (route::Clock::Seconds, crate::fresh::Clock::Seconds), (route::Clock::Random, crate::fresh::Clock::Random)] {
            assert_eq!(class(Expr::Fresh { id: "tick".into(), clock }), Ok((Class::Fresh { value: "tick".into(), id: "tick".into(), clock: said }, 0)));
        }
        assert_eq!(class(Expr::Cookie { name: "sid".into(), here: true }), Ok((Class::Minted { name: "sid".into() }, 0)));
        let read = Expr::Read { step: "x0".into(), at: route::At::Json { pointer: "/token".into() } };
        let wrapped = Expr::Join { parts: vec![Expr::text("Bearer "), read, Expr::text("")], with: String::new() };
        match class(wrapped) {
            Ok((Class::Derived { origin }, 0)) => assert_eq!((origin.exchange, origin.url.as_str(), origin.wrap), (0, "https://shop.example/api/token", Some(("Bearer ".to_string(), String::new())))),
            other => panic!("{other:?}"),
        }
        // A clock's reading read as one fresh id, and two clocks or chance in it as none.
        assert_eq!(class(Expr::Stamp { form: "t{ms}".into() }), Ok((Class::Fresh { value: "t{ms}".into(), id: "{ms}".into(), clock: crate::fresh::Clock::Millis }, 0)));
        assert_eq!(class(Expr::Stamp { form: "{ms}{s}".into() }).unwrap_err().0, "a graph's fresh id is one reading of one clock");
        assert_eq!(class(Expr::Stamp { form: "{ms}{d4}".into() }).unwrap_err().0, "a graph's fresh id is one reading of one clock");
    }

    /// A way no class of a graph's field means is refused with its reason: a read of a step that is no call of the
    /// walk, a pick from a list, a piece of anything but the caller's value, a program with no evidence, a swap that
    /// is not the caller's word written some way, and every other expression by its name.
    #[test]
    fn a_way_no_class_means_is_refused_with_its_reason() {
        let body = secret_q_body();
        let hole = a_hole(Place::Query("x".into()), Expr::text(""));
        let why = |expr: Expr| class_of(&body, &hole, &expr).map(|_| ()).unwrap_err();
        let slot = || Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false };
        assert_eq!(why(Expr::Read { step: "login".into(), at: route::At::Json { pointer: "/t".into() } }), ("a read of a step that is no call of the walk", "login".to_string()));
        let pick = Expr::Pick { step: "x0".into(), list: "/items".into(), fits: route::expr::Fits::Equals { at: "/name".into(), is: Box::new(slot()) }, take: "/id".into() };
        assert_eq!(why(pick).0, "a graph has no class for a value picked from a list in an earlier reply");
        assert_eq!(why(Expr::Slice { of: Box::new(slot()), from: 0, len: 2 }).0, "a piece of anything but the caller's value is no class of a graph's");
        assert_eq!(why(Expr::Program { source: "x".into(), evidence: None }).0, "a program with no evidence of how it was made");
        assert_eq!(why(Expr::Program { source: "x".into(), evidence: Some(serde_json::json!("not evidence")) }).0, "a program with no evidence of how it was made");
        let hash = why(Expr::Hash { algo: route::Algo::Md5, of: Box::new(Expr::Join { parts: vec![slot()], with: ";".into() }) });
        assert!(hash.0 == "a digest over what no recipe's part means" && hash.1.contains("Slot"), "{hash:?}");
        let other = why(Expr::Stored { area: route::expr::Area::Local, key: "k".into() });
        assert_eq!(other, ("no class of a graph's field fills a place this way", "Stored".to_string()));
        // A swap is the caller's word written some way, over a value a graph holds a word in.
        let swap = |within: Expr, now: Expr| Expr::Swap { within: Box::new(within), was: "lamp".into(), now: Box::new(now), inside: None };
        let written = |of: Expr| Expr::Written { of: Box::new(of), how: route::How::Percent };
        let given = || Expr::Given { name: "q".into() };
        let kind = "a swap of anything but the caller's value written some way";
        assert_eq!(why(swap(Expr::text("a lamp"), given())).0, kind);
        assert_eq!(why(swap(Expr::text("a lamp"), written(slot()))).0, kind);
        assert_eq!(why(swap(Expr::Cookie { name: "sid".into(), here: false }, written(given()))).0, "a swap into a value no graph holds a word in");
        let (class, held) = class_of(&body, &hole, &swap(swap(Expr::text("a lamp lamp"), written(given())), Expr::Written { of: Box::new(Expr::Given { name: "n".into() }), how: route::How::Upper })).unwrap();
        assert_eq!(class, Class::Constant { value: "a lamp lamp".into(), origin: None });
        assert_eq!(held.iter().map(|h| (h.input.as_str(), h.written)).collect::<Vec<_>>(), [("q", Written::Percent), ("n", Written::Upper)], "the innermost word first, as the graph holds them");
    }

    /// A hole a graph says by what its way comes to (a reading of the clock) is the graph's when it has the one way;
    /// give it a second and the body says more than a graph does.
    #[test]
    fn a_hole_filled_by_a_reading_of_the_clock_is_a_graphs_with_one_way_only() {
        let items = serde_json::json!({ "items": [] });
        let stamp = a_hole(Place::Query("t".into()), Expr::Stamp { form: "{ms}".into() });
        let body = body_of(vec![script_step("x0", "/api/search", vec![stamp.clone()], &items)]);
        assert!(a_graph_says(&body, &body.steps[0], &body.steps[0].holes[0]));
        let mut twice = stamp;
        twice.ways.push(Way { rung: 0, expr: Expr::text("0") });
        assert!(!a_graph_says(&body, &body.steps[0], &twice));
        // A hole with no way, or one no class means, is none a graph says.
        let mut empty = a_hole(Place::Query("t".into()), Expr::text("x"));
        empty.ways.clear();
        assert!(!a_graph_says(&body, &body.steps[0], &empty));
        assert!(!a_graph_says(&body, &body.steps[0], &a_hole(Place::Query("t".into()), Expr::Stored { area: route::expr::Area::Local, key: "k".into() })));
    }

    /// What a route that keeps the body asks of its callers: each slot, whether it is secret, and the word the walk
    /// gave it, where a way of the body says it.
    #[test]
    fn a_body_asks_each_slot_with_what_the_walk_gave_it() {
        let items = serde_json::json!({ "items": [] });
        let slot = |name: &str, or: Option<&str>| Expr::Slot { name: name.into(), or: or.map(String::from), optional: false };
        let holes = vec![
            a_hole(Place::Query("q".into()), slot("q", Some("lamp"))),
            a_hole(Place::Header("x-key".into()), slot("key", None)),
            a_hole(Place::Query("n".into()), Expr::Written { of: Box::new(slot("n", Some("7"))), how: route::How::Percent }),
        ];
        let mut body = body_of(vec![script_step("x0", "/api/search", holes, &items)]);
        body.slots.push(route::Slot { name: "key".into(), secret: true, example: None, choices: Vec::new() });
        let asked = asked_as_walked(&body);
        assert_eq!(asked, vec![("q".to_string(), false, Some("lamp".to_string())), ("key".to_string(), true, None), ("n".to_string(), false, Some("7".to_string()))]);
        assert_eq!(asked_as_walked(&body_of(vec![script_step("x0", "/api/search", vec![], &items)])), vec![]);
    }

    /// With a body stored beside a graph whose step is a binary body the graph cannot open, the stored body's
    /// form and its fields' holes are what runs; a hole the graph's step has no place for is dropped, and said.
    #[test]
    fn a_binary_body_the_graph_cannot_open_is_the_stored_bodys_in_the_overlay() {
        let items = serde_json::json!({ "items": [] });
        let wire = route::Form::Wire { codec: route::wire::Codec::Protobuf, template: serde_json::json!({ "1": null }) };
        let mut step = script_step("x7", "/api/search", vec![a_hole(Place::Json("/1".into()), Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false }), a_hole(Place::Query("lang".into()), Expr::text("de"))], &items);
        step.body = Some(wire.clone());
        let stored = body_of(vec![step]);
        let mut graph = the_graph(vec![graph_step_at(0, "/api/search", serde_json::json!([]), &items)]);
        graph.steps[0].body = Some(Body::Other);
        let laid = overlay(&graph, Some(&stored));
        assert_eq!(laid.body.steps[0].body, Some(wire), "the stored body's own form");
        assert!(laid.laid.contains(&("x0".to_string(), Place::Json("/1".into()))), "{:?}", laid.laid);
        assert_eq!(laid.body.steps[0].holes.iter().filter(|h| h.at == Place::Json("/1".into())).count(), 1);
        assert!(laid.body.slots.iter().any(|s| s.name == "q"), "the slot its hole asks");
        assert_eq!(laid.dropped, ["step x7, query lang: the graph's step sends nothing there"]);
        // The same step whose graph says another kind of body is left to the graph.
        let mut json = graph.clone();
        json.steps[0].body = Some(Body::Form { fields: vec![] });
        assert!(!matches!(overlay(&json, Some(&stored)).body.steps[0].body, Some(route::Form::Wire { .. })));
    }

    /// What the loop reads of a step besides its request is said of a body whole: each step is named by its place
    /// in the walk (or the next free one), each way a value is made is a field of its kind, and the query is the
    /// address's, each key a hole and each fixed value written in.
    #[test]
    fn a_skeleton_names_each_step_and_says_each_way_the_loop_reads() {
        let items = serde_json::json!({ "items": [{ "id": 1 }] });
        let token = script_step("x2", "/api/session", vec![], &serde_json::json!({ "token": "t" }));
        let slot = || Expr::Slot { name: "q".into(), or: None, optional: false };
        let pick = Expr::Pick { step: "x2".into(), list: "/items".into(), fits: route::expr::Fits::Equals { at: "/name".into(), is: Box::new(slot()) }, take: "/id".into() };
        let holes = vec![
            a_hole(Place::Header("x-pick".into()), pick),
            a_hole(Place::Query("n".into()), Expr::Given { name: "q".into() }),
            a_hole(Place::Query("size".into()), Expr::File { slot: "photo".into(), fact: route::FileFact::Size }),
            a_hole(Place::Query("name".into()), Expr::File { slot: "photo".into(), fact: route::FileFact::Name }),
            a_hole(Place::Query("sid".into()), Expr::Cookie { name: "sid".into(), here: false }),
            a_hole(Place::Query("tick".into()), Expr::Fresh { id: "abc-1".into(), clock: route::Clock::Seconds }),
            a_hole(Place::Query("ms".into()), Expr::Fresh { id: "abc-2".into(), clock: route::Clock::Millis }),
            a_hole(Place::Query("rnd".into()), Expr::Fresh { id: "abc-3".into(), clock: route::Clock::Random }),
            a_hole(Place::Query("lang".into()), Expr::text("de")),
            a_hole(Place::Header("x-empty".into()), Expr::Nothing { after: None }),
        ];
        let mut body = body_of(vec![token, script_step("search", "/api/search", holes, &items)]);
        body.slots[0].secret = true;
        let graph = skeleton(&body);
        assert_eq!(graph.steps.iter().map(|s| s.exchange).collect::<Vec<_>>(), [2, 3], "a step named otherwise takes the next free number");
        let search = &graph.steps[1];
        assert_eq!(search.url, "https://shop.example/api/search?n={n}&size={size}&name={name}&sid={sid}&tick={tick}&ms={ms}&rnd={rnd}&lang=de");
        let at = |loc: Loc| search.fields.iter().filter(|f| f.loc == loc).map(|f| f.class.clone()).collect::<Vec<_>>();
        let input = Class::Input { name: "q".into(), secret: true, default: None, optional: false };
        match at(Loc::Header("x-pick".into())).as_slice() {
            [Class::Derived { origin }, held] => {
                assert_eq!((origin.exchange, &origin.at), (2, &At::Json { pointer: "/items".into() }));
                assert_eq!(held, &input, "the word the item is held to is the caller's");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(at(Loc::Query("n".into())), [input]);
        assert_eq!(at(Loc::Query("size".into())), [Class::File { name: "photo".into(), of: crate::upload::FileFact::Size }]);
        assert_eq!(at(Loc::Query("name".into())), [Class::File { name: "photo".into(), of: crate::upload::FileFact::Name }]);
        assert_eq!(at(Loc::Query("sid".into())), [Class::Minted { name: "sid".into() }]);
        assert_eq!(at(Loc::Query("tick".into())), [Class::Fresh { value: "abc-1".into(), id: "abc-1".into(), clock: crate::fresh::Clock::Seconds }]);
        assert_eq!(at(Loc::Query("ms".into())), [Class::Fresh { value: "abc-2".into(), id: "abc-2".into(), clock: crate::fresh::Clock::Millis }]);
        assert_eq!(at(Loc::Query("rnd".into())), [Class::Fresh { value: "abc-3".into(), id: "abc-3".into(), clock: crate::fresh::Clock::Random }]);
        assert_eq!(at(Loc::Query("lang".into())), [Class::Constant { value: "de".into(), origin: None }]);
        assert_eq!(at(Loc::Header("x-empty".into())), [Class::Constant { value: String::new(), origin: None }], "a place with nothing the loop reads is a constant with no value");
        assert!(!search.reads_page && !search.foreign && !graph.provisional);
    }

    /// A step the body says writes, which the ledger's rule would read as one that only asks, is held to its method; a
    /// body carries no form a graph reads for a binary body or an upload of no known way; and what a body holds open
    /// or sends from a page the skeleton keeps.
    #[test]
    fn a_skeleton_keeps_what_the_body_says_of_a_step_beyond_its_request() {
        let items = serde_json::json!({ "items": [] });
        let mut step = script_step("x0", "/api/search", vec![], &items);
        step.writes = true;
        step.script = Some(route::Caller { origin: Some("https://shop.example".into()) });
        step.body = Some(route::Form::Upload { slot: "photo".into(), protocol: serde_json::json!("sideways"), content_type: None });
        let mut open = a_hole(Place::Query("v".into()), Expr::text("once"));
        open.open = true;
        step.holes.push(open);
        let graph = skeleton(&body_of(vec![step.clone()]));
        assert!(graph.steps[0].foreign, "a GET the body says writes is held to its method");
        assert!(matches!(graph.steps[0].body, Some(Body::Other)), "an upload no graph reads is no body");
        assert!(graph.provisional);
        assert_eq!(graph.page_origin.as_deref(), Some("https://shop.example"));
        assert!(matches!(graph.steps[0].fields[0].class, Class::Unconfirmed { .. }), "{:?}", graph.steps[0].fields);
        step.body = Some(route::Form::Wire { codec: route::wire::Codec::Protobuf, template: serde_json::json!({}) });
        assert!(matches!(skeleton(&body_of(vec![step.clone()])).steps[0].body, Some(Body::Other)));
        step.body = Some(route::Form::Upload { slot: "photo".into(), protocol: serde_json::json!({ "kind": "single" }), content_type: Some("image/png".into()) });
        assert!(matches!(skeleton(&body_of(vec![step])).steps[0].body, Some(Body::Upload { .. })));
    }

    /// What the node keeps beside a body (the page's markup, the page its calls go out from) is set on the body's
    /// skeleton from the route's graph, and a page the graph does not name falls back to the one the body's calls go out
    /// from; the steps are the body's.
    #[test]
    fn a_skeleton_beside_a_graph_carries_what_the_node_keeps_of_the_page() {
        let items = serde_json::json!({ "items": [] });
        let mut step = script_step("x0", "/api/search", vec![], &items);
        step.script = Some(route::Caller { origin: Some("https://shop.example".into()) });
        let body = body_of(vec![step]);
        let kept = Graph {
            page_html: Some("<html>kept</html>".into()),
            page: Some("https://shop.example/find".into()),
            page_origin: Some("https://app.shop.example".into()),
            scripts: vec![crate::signing::Script { url: "https://shop.example/app.js".into(), body: "var a=1".into() }],
            api: vec![crate::signing::Answer { url: "https://shop.example/config.json".into(), status: 200, mime: "application/json".into(), body: "{}".into() }],
            joined: vec![0, 99],
            ..Graph::default()
        };
        let beside = skeleton_beside(&body, &kept);
        assert_eq!(beside.page_html.as_deref(), Some("<html>kept</html>"));
        assert_eq!(beside.page.as_deref(), Some("https://shop.example/find"));
        assert_eq!((beside.scripts.len(), beside.api.len()), (1, 1));
        assert_eq!(beside.page_origin.as_deref(), Some("https://app.shop.example"), "the route's own page, not the body's calls'");
        assert_eq!(beside.joined, vec![0], "joined exchanges present in the body's skeleton are preserved and absent ones dropped");
        assert_eq!(beside.steps.len(), 1);
        let bare = skeleton_beside(&body, &Graph::default());
        assert_eq!((bare.page_html, bare.page, bare.page_origin.as_deref()), (None, None, Some("https://shop.example")));
        assert!(bare.joined.is_empty());

        // When a page-signed step carries both a sighting `Expr::Function` hole and a separate non-function page
        // signature producer, `skeleton_beside` must copy the *complete* `page_producers` list so `client.rs`
        // (`made_by_its_functions`) does not mistake a partial all-function list for full signing coverage.
        let mut mixed_step = script_step(
            "x0",
            "/api/fares",
            vec![a_hole(
                Place::Header("x-place".into()),
                Expr::Function { module: "100".into(), export: "place".into(), args: vec![] },
            )],
            &items,
        );
        mixed_step.page = true;
        let mixed_body = body_of(vec![mixed_step]);
        let mixed_graph: Graph = serde_json::from_value(serde_json::json!({
            "provisional": false,
            "steps": [{
                "exchange": 0, "method": "GET", "status": 200, "url": "https://shop.example/api/fares",
                "needs_browser": false, "page_signed": true, "fields": [],
                "page_producers": [
                    { "loc": { "in": "header", "key": "x-place" }, "producer": { "script": "https://shop.example/a.js", "at": 0 }, "recalled": "PLACE-AAA", "function": { "module": "100", "export": "place", "args": [] } },
                    { "loc": { "in": "header", "key": "x-page-only-sig" }, "producer": { "script": "https://shop.example/b.js", "at": 4 }, "recalled": "SIG-1" }
                ]
            }]
        }))
        .unwrap();
        let mixed_skel = skeleton_beside(&mixed_body, &mixed_graph);
        assert_eq!(mixed_skel.steps[0].page_producers.len(), 2, "must not drop sibling non-function page producer");
        assert!(mixed_skel.steps[0].page_producers.iter().any(|p| p.function.is_none()), "partial all-function list would bypass full page signing");
    }

    /// The world of one replay says what it has: a step is answered once its reply is held, a name that is no
    /// step's is never answered, and two origins are one site only when they name the same host (or one site's hosts).
    #[test]
    fn a_replays_world_says_which_steps_are_answered_and_which_origins_are_one_site() {
        use route::World as _;
        let graph = one_call();
        let (inputs, fresh) = (HashMap::new(), HashMap::new());
        let responses = HashMap::from([(0usize, searched("https://shop.example/api/search?q=lamp"))]);
        let reading = Reading { now: 0, seed: 1 };
        let world = Replaying { graph: &graph, inputs: &inputs, fetch: &Empty { jar: false }, responses: &responses, fresh: &fresh, reading, chance: Box::new(reading.chance()) };
        assert!(world.answered("x0"));
        assert!(!world.answered("x1"), "a step not yet answered");
        assert!(!world.answered("login"), "a name that is no step's");
        assert!(world.same_site("https://shop.example", "https://shop.example/other"));
        assert!(!world.same_site("https://shop.example", "https://other.example"));
        assert!(!world.same_site("not an origin", "not an origin"), "nothing that is no origin is a site");
    }

    /// The world a body is read in by itself knows nothing of the session: a slot is what the walk sent for it (or a
    /// mark where the caller's word stands), a made-up id is itself, the clock stands at nought, chance is
    /// noughts, and the jar, a reply, a file and an answer are none.
    #[test]
    fn a_walks_own_world_holds_only_what_the_body_says_by_itself() {
        use route::World as _;
        let slot = || Expr::Slot { name: "q".into(), or: Some("lamp".into()), optional: false };
        assert_eq!(walked_value(&slot(), false).as_deref(), Some("lamp"));
        assert_eq!(walked_value(&slot(), true), Some(mark("q")), "the caller's word stands as a mark");
        assert_eq!(walked_value(&Expr::Given { name: "q".into() }, false), None, "the caller gave nothing");
        assert_eq!(walked_value(&Expr::Cookie { name: "sid".into(), here: false }, false), None, "no jar");
        assert_eq!(walked_value(&Expr::Read { step: "x0".into(), at: route::At::Json { pointer: "/t".into() } }, false), None, "no reply");
        assert_eq!(walked_value(&Expr::Nothing { after: Some("x0".into()) }, false), None, "no step is answered");
        assert_eq!(walked_value(&Expr::Fresh { id: "abc-1".into(), clock: route::Clock::Millis }, false).as_deref(), Some("abc-1"));
        assert_eq!(walked_value(&Expr::Stamp { form: "{ms}-{d3}".into() }, false).as_deref(), Some("0-000"));
        let file = Expr::File { slot: "photo".into(), fact: route::FileFact::Size };
        assert_eq!(walked_value(&file, true), None, "no file is opened");
        let mut world = Walked { marked: false };
        assert!(world.same_site("https://shop.example", "https://shop.example") && !world.same_site("https://shop.example", "https://other.example"));
        assert_eq!((world.now_ms(), world.digits(4), world.fresh("id", route::Clock::Random)), (0, "0000".to_string(), "id".to_string()));
    }

    /// The rung a request was made at is the highest rung any of its holes needed, and past the page the browser.
    #[test]
    fn a_request_is_made_at_the_highest_rung_any_of_its_holes_needed() {
        use crate::rung::Rung;
        let built = |rung: u8| route::Built { method: "GET".into(), url: "https://shop.example/".parse().unwrap(), headers: vec![], body: None, made: vec![(Place::Query("a".into()), 0), (Place::Query("b".into()), rung)], ways: vec![] };
        for (rung, said) in [(0, Rung::Walk), (1, Rung::Expression), (2, Rung::Function), (3, Rung::Bundle), (4, Rung::Page), (5, Rung::Browser), (9, Rung::Browser)] {
            assert_eq!(rung_of(&built(rung)), said, "rung {rung}");
        }
        assert_eq!(rung_of(&route::Built { made: vec![], ..built(0) }), Rung::Walk, "a request no hole made is the walk's");
    }

    /// Where the filler stops, replay says the error it would have: the caller's slot, a value an earlier reply
    /// did not hold (which a call may step past), a place that needs the browser, a body that cannot be built, a
    /// value that breaks it, an address that is none, another origin, and a value the route will not read.
    #[test]
    fn where_the_filler_stops_replay_says_its_own_error_for_it() {
        use route::Why;
        let graph = one_call();
        let step = &graph.steps[0];
        let q = || Some(Place::Query("q".into()));
        let refusal = |why: Why, built: Option<&route::Built>| refusal_of(&route::Stuck { at: q(), why }, 2, step, built);
        let (e, past) = refusal(Why::Slot("q".into()), None);
        assert!(matches!(&e, ReplayError::MissingInput(n) if n == "q") && !past, "{e}");
        for why in [Why::Source { step: "x0".into() }, Why::Short] {
            let (e, past) = refusal(why, None);
            assert!(matches!(&e, ReplayError::SourceMissing { step: 2, url, loc } if *url == step.url && *loc == Loc::Query("q".into())) && past, "{e}");
        }
        for why in [Why::Gap, Why::NotWrapped] {
            let (e, past) = refusal(why, None);
            assert!(matches!(&e, ReplayError::SourceMissing { step: 2, .. }) && !past, "{e}: a list with a hole in it is not stepped past");
        }
        let (e, _) = refusal_of(&route::Stuck { at: None, why: Why::Short }, 1, step, None);
        assert!(matches!(&e, ReplayError::SourceMissing { loc, .. } if *loc == Loc::Url), "{e}: a stop of no place is the address's");
        let (e, past) = refusal(Why::File { slot: "photo".into(), reason: "no such file".into() }, None);
        assert!(matches!(&e, ReplayError::File { input, reason } if input == "photo" && reason == "no such file") && !past);
        let built = route::Built { method: "GET".into(), url: "https://shop.example/built?q=1".parse().unwrap(), headers: vec![], body: None, made: vec![], ways: Vec::new() };
        for why in [Why::Needs(3), Why::NotSent("header x".into()), Why::Unbuilt] {
            let (e, past) = refusal(why.clone(), None);
            assert!(matches!(&e, ReplayError::NeedsBrowser { step: 2, url, loc } if *url == step.url && *loc == Loc::Query("q".into())) && !past, "{e}");
            let (e, _) = refusal(why, Some(&built));
            assert!(matches!(&e, ReplayError::NeedsBrowser { url, .. } if url == "https://shop.example/built?q=1"), "the request as far as it was built: {e}");
        }
        let (e, _) = refusal(Why::Body, None);
        assert!(matches!(&e, ReplayError::UnsupportedBody { step: 2, url } if *url == step.url), "{e}");
        let (e, _) = refusal(Why::Breaks { part: "note".into() }, None);
        assert!(matches!(&e, ReplayError::BreaksBody { step: 2, part, .. } if part == "note"), "{e}");
        let (e, _) = refusal(Why::BadUrl("no scheme".into()), None);
        assert!(matches!(&e, ReplayError::BadUrl(why) if why == "no scheme"), "{e}");
        let (e, _) = refusal(Why::OtherOrigin { own: "https://a.example".into(), to: "https://b.example".into() }, None);
        assert!(matches!(&e, ReplayError::Transport(why) if why.contains("https://a.example") && why.contains("https://b.example")), "{e}");
        for why in [Why::Unread("tomorrow-ish".into()), Why::NotListed("Atlantis".into())] {
            let stuck = route::Stuck { at: q(), why };
            let (e, past) = refusal_of(&stuck, 2, step, None);
            assert!(matches!(&e, ReplayError::Refused(said) if *said == stuck.to_string()) && !past, "{e}");
        }
    }

    /// A refusal replay and the filler agree on is held alike, and counted as one held.
    #[test]
    fn a_refusal_both_builders_make_for_the_same_reason_is_held_alike() {
        let graph = one_call();
        let before = HELD.with(|held| held.get());
        let stuck = route::Stuck { at: Some(Place::Query("q".into())), why: route::Why::Slot("q".into()) };
        held_alike(&graph.steps[0], &Err((stuck, None)), Err(&ReplayError::MissingInput("q".into())));
        assert_eq!(HELD.with(|held| held.get()), (before.0, before.1 + 1));
    }

    /// A filler that stops where replay builds a request fails the test it shows in.
    #[test]
    #[should_panic(expected = "replay built a request, and the filler stopped")]
    fn a_filler_that_stops_where_replay_builds_fails_the_test() {
        let graph = one_call();
        let theirs = Request { method: "GET".into(), url: "https://shop.example/api/search?q=lamp&n=10".parse().unwrap(), exchange: 0, headers: vec![], body: None };
        let stuck = route::Stuck { at: None, why: route::Why::Short };
        held_alike(&graph.steps[0], &Err((stuck, None)), Ok((&theirs, crate::rung::Rung::Walk)));
    }

    /// A filler that builds where replay stops fails the test it shows in.
    #[test]
    #[should_panic(expected = "replay stopped (no value given for input `q`), and the filler built a request")]
    fn a_filler_that_builds_where_replay_stops_fails_the_test() {
        let graph = one_call();
        let ours = route::Built { method: "GET".into(), url: "https://shop.example/api/search?q=lamp&n=10".parse().unwrap(), headers: vec![], body: None, made: vec![], ways: Vec::new() };
        held_alike(&graph.steps[0], &Ok(ours), Err(&ReplayError::MissingInput("q".into())));
    }

    /// Two refusals for two reasons fail the test they show in, even where both stop at the same step.
    #[test]
    #[should_panic(expected = "and the filler stopped for another reason")]
    fn two_builders_that_stop_for_different_reasons_fail_the_test() {
        let graph = one_call();
        let stuck = route::Stuck { at: Some(Place::Query("q".into())), why: route::Why::Body };
        held_alike(&graph.steps[0], &Err((stuck, None)), Err(&ReplayError::MissingInput("q".into())));
    }

    /// Every route a node holds, read from its own folder: each is said as a body, and replayed against a transport
    /// that answers everything with an empty reply, with nothing given and with every slot written anew, with a jar
    /// and without. Each request replay builds, and each step it cannot build, is one the filler is held to.
    ///
    /// `UNBROWSE_ROUTES=<a node's routes folder> cargo test -p unbrowse-learn the_routes_a_node_holds -- --nocapture`.
    /// The routes are the owner's and live outside the repository; with no folder named there is nothing to read.
    #[test]
    fn the_routes_a_node_holds_fill_as_replay_builds_them() {
        let _offline = crate::http::offline();
        let Some(dir) = std::env::var_os("UNBROWSE_ROUTES") else { return };
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).expect("the routes folder").filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        let (mut read, mut unread, mut refused) = (0usize, 0usize, 0usize);
        let mut differing: Vec<String> = Vec::new();
        let before = HELD.with(|held| held.get());
        for file in &files {
            let graph = std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()).and_then(|v| serde_json::from_value::<Graph>(v.get("graph")?.clone()).ok());
            let Some(graph) = graph.filter(|g| !g.steps.is_empty()) else {
                unread += 1;
                continue;
            };
            read += 1;
            let body = from_graph(&graph, "site.example");
            let written = serde_json::to_string(&body).expect("a body is written");
            assert_eq!(serde_json::from_str::<route::Route>(&written).expect("a body written is read"), body, "{}", file.display());
            refused += usize::from(body.refused().is_some());
            let anew: HashMap<String, String> = body.asked().into_iter().map(|name| (name.to_string(), format!("another {name}"))).collect();
            for inputs in [HashMap::new(), anew] {
                for jar in [false, true] {
                    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let _ = crate::replay::replay(&graph, &inputs, &mut Empty { jar });
                    }));
                    if run.is_err() {
                        differing.push(file.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    }
                }
            }
        }
        differing.sort();
        differing.dedup();
        let held = HELD.with(|held| held.get());
        eprintln!(
            "{read} routes read ({unread} files hold no graph this build reads); {} requests and {} refusals held to replay; {refused} bodies read a step that is not before them; {} routes differ",
            held.0 - before.0,
            held.1 - before.1,
            differing.len()
        );
        assert!(differing.is_empty(), "the filler differs from replay on {} of {read} routes: {differing:?}", differing.len());
    }

    /// Every route a node holds, said as a body and run as one (`replay_body`) beside its graph run by replay, against
    /// a transport that answers everything with an empty reply, with nothing given and with every slot written anew,
    /// with a jar and without, the clock held: the same requests go out, and the call comes to the same end.
    ///
    /// `UNBROWSE_ROUTES=<a node's routes folder> cargo test -p unbrowse-learn the_routes_a_node_holds -- --nocapture`.
    #[test]
    fn the_routes_a_node_holds_run_as_bodies_as_their_graphs_run() {
        let _offline = crate::http::offline();
        let Some(dir) = std::env::var_os("UNBROWSE_ROUTES") else { return };
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&dir).expect("the routes folder").filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        let (mut read, mut runs, mut requests, mut refusals, mut answered, mut readings) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
        let mut differing: Vec<String> = Vec::new();
        // Where a graph's address leaves out a key its own fields send: the skeleton's names it, in an error's text.
        let mut addressed: Vec<String> = Vec::new();
        crate::fresh::HELD.with(|held| held.set(Some(1_794_398_400_000)));
        for file in &files {
            let graph = std::fs::read_to_string(file).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()).and_then(|v| serde_json::from_value::<Graph>(v.get("graph")?.clone()).ok());
            let Some(graph) = graph.filter(|g| !g.steps.is_empty()) else { continue };
            read += 1;
            let body = from_graph(&graph, "site.example");
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let anew: HashMap<String, String> = body.asked().into_iter().map(|name| (name.to_string(), format!("another {name}"))).collect();
            let mut said: Option<String> = None;
            // What the loop reads off each step besides its request, read off the skeleton as off the graph.
            let skeleton = skeleton(&body);
            let reading = |g: &Graph, n: usize| {
                let s = &g.steps[n];
                let judged = crate::answer::Judged::of(s);
                let fresh: Vec<String> = s.fields.iter().filter_map(|f| if let Class::Fresh { id, .. } = &f.class { Some(id.clone()) } else { None }).collect();
                let reads: Vec<(String, usize)> = s.fields.iter().filter_map(|f| if let Class::Derived { origin } = &f.class { Some((f.loc.to_string(), origin.exchange)) } else { None }).collect();
                // A caller's value the walk sent, which a read keyed by it follows (`rekeyed`).
                let defaults: Vec<(String, String)> = s.fields.iter().filter_map(|f| if let Class::Input { name, default: Some(was), .. } = &f.class { Some((name.clone(), was.clone())) } else { None }).collect();
                // The address as the loop reads it: its path (where the request goes, and the ledger's rule). Its
                // query is read into nothing but the text of an error, and is compared on its own below.
                let path = s.url.split('?').next().unwrap_or_default();
                format!(
                    "{} {} {} {path} {:?} on_load {} sets_cookie {} reads_page {} signed {} writes {} judged {:?} feeds_later {} fresh {fresh:?} reads {reads:?} defaults {defaults:?}",
                    s.exchange, s.method, s.status, s.response_shape, s.on_load, s.sets_cookie, s.reads_page, s.is_page_signed(), crate::ledger::writes(s), (judged.status, judged.writes, judged.sends_a_secret), g.feeds_later(n)
                )
            };
            readings += graph.steps.len();
            if let Some(n) = (0..graph.steps.len().min(skeleton.steps.len())).find(|&n| graph.steps[n].url != skeleton.steps[n].url) {
                addressed.push(format!("{name}: step {} {} written {}", n + 1, graph.steps[n].url.split('?').next().unwrap_or_default(), skeleton.steps[n].url.split_once('?').map_or("", |(_, q)| q)));
            }
            if skeleton.steps.len() != graph.steps.len() {
                said = Some(format!("the skeleton has {} steps, the graph {}", skeleton.steps.len(), graph.steps.len()));
            } else if let Some(n) = (0..graph.steps.len()).find(|&n| reading(&graph, n) != reading(&skeleton, n)) {
                let (a, b) = (reading(&graph, n), reading(&skeleton, n));
                let from = a.char_indices().zip(b.chars()).find(|((_, x), y)| x != y).map_or(a.len().min(b.len()), |((i, _), _)| i);
                let from = a[..from].rfind(' ').map_or(0, |i| i + 1);
                said = Some(format!("step {} reads otherwise, from: the graph {:?}, the skeleton {:?}", n + 1, a[from..].chars().take(300).collect::<String>(), b[from..].chars().take(300).collect::<String>()));
            }
            for (given, inputs) in [("nothing given", HashMap::new()), ("every slot anew", anew)] {
                for jar in [false, true] {
                    let end = |r: Result<crate::replay::HttpReplay, ReplayError>| match r {
                        Ok(called) => Ok(format!("{:?} {:?} {}", called.steps, called.rungs, called.target.status)),
                        Err(e) => Err(e.to_string()),
                    };
                    let (mut theirs, mut ours) = (Kept { jar, ..Kept::default() }, Kept { jar, ..Kept::default() });
                    let by_graph = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| end(crate::replay::replay(&graph, &inputs, &mut theirs))));
                    let by_body = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| end(crate::replay::replay_body(&body, &inputs, &mut ours))));
                    runs += 1;
                    let how = format!("{given}, {}", if jar { "a jar" } else { "no jar" });
                    let (Ok(by_graph), Ok(by_body)) = (by_graph, by_body) else {
                        said.get_or_insert(format!("{how}: a run panicked"));
                        continue;
                    };
                    if theirs.sent != ours.sent {
                        let at = theirs.sent.iter().zip(&ours.sent).position(|(a, b)| a != b).unwrap_or(theirs.sent.len().min(ours.sent.len()));
                        said.get_or_insert(format!("{how}: request {} differs: replay {:?}, the body {:?}", at + 1, theirs.sent.get(at), ours.sent.get(at)));
                    } else if by_graph != by_body {
                        said.get_or_insert(format!("{how}: the same {} requests, and replay ends {by_graph:?}, the body {by_body:?}", ours.sent.len()));
                    } else {
                        requests += ours.sent.len();
                        refusals += usize::from(by_body.is_err());
                        answered += usize::from(by_body.is_ok());
                    }
                }
            }
            if let Some(said) = said {
                differing.push(format!("{name}: {said}"));
            }
        }
        crate::fresh::HELD.with(|held| held.set(None));
        eprintln!("{read} routes read, {readings} steps' readings compared, {runs} runs; where the two agree, {requests} requests compared, {refusals} runs refused alike and {answered} answered alike; {} routes differ", differing.len());
        for d in &differing {
            eprintln!("  {}", d.chars().take(700).collect::<String>());
        }
        eprintln!("{} routes' graphs write an address with fewer keys than their fields send, which the skeleton writes in:", addressed.len());
        for a in &addressed {
            let keys: Vec<&str> = a.rsplit_once(" written ").map_or("", |(_, q)| q).split('&').filter_map(|kv| kv.split('=').next()).collect();
            eprintln!("  {} keys {keys:?}", a.split(" written ").next().unwrap_or_default());
        }
        assert!(differing.is_empty(), "a body runs otherwise than its graph on {} of {read} routes", differing.len());
    }
}

