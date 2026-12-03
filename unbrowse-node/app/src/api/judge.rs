//! An agent's word on a route, from reading its answers (`unbrowse_judge`): a page it doesn't do, what its answer
//! really is, and which of the answer's fields are the answer. The agent that drives a page knows what it asked for and
//! can tell an empty list, a suggestion box or the wrong tab from it; the node keeps what the agent says rather than
//! match words to guess it, and the next `unbrowse_do` acts on it.

use super::*;

/// The longest name an agent gives a route, and the most fields and pages it keeps of what agents said.
const LONGEST_NAME: usize = 200;
const MOST_FIELDS: usize = 64;
const MOST_WRONG_PAGES: usize = 200;
/// The most values an agent wires in one call.
const MOST_LINKS: usize = 200;

/// A route as the agent wires it (`unbrowse_judge` with `links`): the agent read the route's values
/// (`unbrowse_inspect`) and its answers, and says of some what they are, in the words a proposer uses. It is a
/// proposal: the node applies it to the route's graph, checks it against the walk the route was learned from, and
/// asks the site, as walked and for a second value. Kept only when both answer and the second answer is its own;
/// otherwise nothing changes and the reply says why. Never for a route that writes.
pub(super) async fn do_wire(node: &Arc<Node>, a: &Agent, args: &Value) -> Result<Value, Fail> {
    let id = text_arg(args, "route_id");
    let route = store::load_route(&id).ok_or((StatusCode::NOT_FOUND, "no such route on this node: wire a route by the id an unbrowse_do or unbrowse_call reply named".to_string()))?;
    if route.listing.is_some() || route.fetched.is_some() {
        return Err((StatusCode::CONFLICT, "this route is another node's or is listed on the network as it is: its values are not rewired here".into()));
    }
    let said: Vec<(usize, String, String)> = args
        .get("links")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| Some((l.get("step")?.as_u64()? as usize, l.get("at")?.as_str()?.trim().to_string(), l.get("is")?.as_str()?.trim().to_string())))
        .collect();
    let given = args.get("links").and_then(Value::as_array).map_or(0, Vec::len);
    if said.is_empty() || said.len() != given {
        return Err((StatusCode::BAD_REQUEST, "links is a list of {step, at, is}: the step as unbrowse_inspect numbers it, the value's place as unbrowse_inspect names it (at), and what it is".into()));
    }
    if said.len() > MOST_LINKS {
        return Err((StatusCode::BAD_REQUEST, format!("links takes at most {MOST_LINKS} values")));
    }
    let word = text_arg(args, "word").trim().to_string();
    let (n, before) = (node.clone(), (route.graph.steps.len(), route.graph.steps.iter().any(|s| s.is_page_signed())));
    let wired = tokio::task::spawn_blocking(move || learn::wired_by_an_agent(&n.walks, route, &said, Some(word.as_str()).filter(|w| !w.is_empty())))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|why| (StatusCode::CONFLICT, format!("{why}. Nothing was changed.")))?;
    let plain = !wired.graph.steps.iter().any(|s| s.is_page_signed());
    let note = format!("wired {given} value(s): {} step(s) where there were {}, {}", wired.graph.steps.len(), before.0, if plain { "all plain" } else { "a step still the page's to make" });
    store::log_activity(&store::Activity { at: store::now(), who: a.name.clone(), site: wired.site.clone(), what: format!("Wired {}", wired.what), kind: "judge".into(), result: "right".into(), ms: None, unb: None, tx: None, note: Some(note.clone()) });
    Ok(json!({
        "route": route_json(&wired),
        "judged": {
            "wrong_pages": wired.judged.wrong.iter().map(|w| json!({ "page": w.page, "why": w.why })).collect::<Vec<_>>(),
            "named": wired.judged.named,
            "fields": if wired.judged.fields { wired.fields.clone() } else { Vec::new() },
            "writes": wired.judged.writes,
        },
        "next": format!("Kept, on the site's word: {note}. The site answered the route as walked and for the second value with an answer of its own. Call it with unbrowse_call; read its values again with unbrowse_inspect."),
    }))
}

static AGENT_READ_NETWORK: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeSet<(u32, String)>>> = std::sync::LazyLock::new(Default::default);

/// Records that the agent identified by `agent_index` successfully called and received content from network route
/// `route`, authorizing only that agent's subsequent `unbrowse_judge(verdict: "right")` to trigger post-read feedback
/// staking (`coin.use-to-own`).
pub(super) fn note_agent_call(agent_index: u32, route: &store::Route, ok: bool) {
    if ok && route.fetched.is_some() {
        if let Ok(mut s) = AGENT_READ_NETWORK.lock() {
            s.insert((agent_index, route.id.clone()));
        }
    }
}

fn agent_read_route(agent_index: u32, route_id: &str) -> bool {
    AGENT_READ_NETWORK.lock().is_ok_and(|s| s.contains(&(agent_index, route_id.to_string())))
}

/// Loads a route for `unbrowse_judge` by its local route ID, a retired route ID, or the chain entry ID (`0x...`) that
/// `unbrowse_do` returns on the first successful call of a network route (`share::cached`).
fn load_for_judge(id: &str) -> Option<store::Route> {
    store::load_route(id).or_else(|| store::load_retired(id)).or_else(|| crate::share::cached(id))
}

/// Runs `do_judge` and, when the owner's local agent that successfully read a network route's returned content
/// (`route.fetched` + `agent_read_route`, recorded on `r.ok == true` in `api::call::run_route`) confirms
/// `verdict: "right"`, triggers post-read 1% feedback staking (`coin.use-to-own`) bounded by the agent's remaining
/// daily spending cap (`a.cap_usdc`). Remote/gateway/public keys and $0-cap or revoked agents never trigger spending.
pub(super) async fn do_judge_and_stake(node: &Arc<Node>, a: &Agent, args: &Value) -> Result<Value, Fail> {
    let mut out = do_judge(a, args)?;
    let wrong = text_arg(args, "verdict") == "wrong";
    let id = text_arg(args, "route_id");
    if !wrong && !a.revoked && a.cap_usdc > 0.0 && a.gateway.is_none() && crate::remote::arrived_via().is_none() {
        if let Some(route) = load_for_judge(&id) {
            if agent_read_route(a.index, &route.id) {
                if let Some(entry) = route.fetched.as_ref().and_then(|f| f.entry_id.parse::<alloy::primitives::B256>().ok()) {
                    if let Ok(keys) = node.key() {
                        match crate::chain::coins::feedback_stake(&node.chain, keys, entry, Some((a.index, a.cap_usdc))).await {
                            Ok(Some(done)) => {
                                out["next"] = json!(format!("Kept, and staked 1% of spendable balance in this route's coin as feedback (tx {}).", done.tx));
                            }
                            Ok(None) => {}
                            Err(e) => eprintln!("coins: feedback stake for {entry:#x}: {e}"),
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

pub(super) fn do_judge(a: &Agent, args: &Value) -> Result<Value, Fail> {
    let id = text_arg(args, "route_id");
    let wrong = match text_arg(args, "verdict").as_str() {
        "wrong" => true,
        "right" => false,
        _ => return Err((StatusCode::BAD_REQUEST, "verdict is right or wrong".into())),
    };
    let url = text_arg(args, "url").trim().to_string();
    let why = text_arg(args, "why").trim().to_string();
    let what = text_arg(args, "what").split_whitespace().collect::<Vec<_>>().join(" ");
    let fields = list_arg(args, "fields");
    // Whether calling the route changes the site, as the agent saw it (R1.25): true marks it a write, false takes back
    // an earlier mark. A call the node's own rule counts as a write stays one either way.
    let writes = args.get("writes").and_then(Value::as_bool);
    // A route a newer one replaced answered the agent all the same, so it can still be judged.
    // It comes back only once the verdict is one the node keeps: a refused one leaves it retired.
    let route = load_for_judge(&id)
        .ok_or((StatusCode::NOT_FOUND, "no such route on this node: judge a route by the id an unbrowse_do or unbrowse_call reply named".to_string()))?;
    let rid = route.id.clone();
    let page = match url.is_empty() {
        true => None,
        false => Some(store::page_key(&url).ok_or((StatusCode::BAD_REQUEST, "url isn't a page's address".to_string()))?),
    };
    if wrong && page.is_none() && what.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "say which page its answer was wrong for (url), or what its answer really is (what)".into()));
    }
    if wrong && page.is_some() && why.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "say why its answer was wrong for the page (why): the owner reads it".into()));
    }
    if what.chars().count() > LONGEST_NAME {
        return Err((StatusCode::BAD_REQUEST, format!("what is at most {LONGEST_NAME} characters")));
    }
    if fields.len() > MOST_FIELDS {
        return Err((StatusCode::BAD_REQUEST, format!("fields keeps at most {MOST_FIELDS} paths")));
    }
    // A path the route's answer doesn't have would empty every later answer, and the page would be learned again: it is
    // refused, by the shape the route's call answered with when it was learned. A route with no recorded shape (a page
    // read) takes the paths as given.
    if let Some(shape) = route.graph.steps.last().and_then(|s| s.response_shape.as_ref()).filter(|s| s.is_object() && !fields.iter().any(|f| f == unbrowse_learn::fields::ALL)) {
        let known = unbrowse_learn::fields::paths(shape);
        let holds = |f: &str| known.iter().any(|k| k.path == f || [".", "[]", "{}"].iter().any(|m| k.path.starts_with(&format!("{f}{m}"))));
        let missing: Vec<&str> = fields.iter().map(String::as_str).filter(|f| !holds(f)).collect();
        if !missing.is_empty() {
            let some: Vec<&str> = known.iter().take(4).map(|k| k.path.as_str()).collect();
            return Err((StatusCode::BAD_REQUEST, format!("the route's answer has no {}: give paths as the call's result names them (result.fields.returned and fields.more), such as {}", missing.join(", "), some.join(", "))));
        }
    }
    // A route on the network is named by its listing, which peers read: renaming it here would say one thing on this
    // node and another there.
    if !what.is_empty() && (route.listing.is_some() || route.fetched.is_some()) {
        return Err((StatusCode::CONFLICT, "this route is named by its listing on the network, so it isn't renamed here: judge the page wrong (url) instead, or report it with unbrowse_report".into()));
    }
    let by = a.name.clone();
    if store::load_route(&rid).is_none() {
        let _ = store::restore_retired(&rid);
    }
    let judged = store::update_route(&rid, |r| {
        if let Some(page) = &page {
            let kept: Vec<store::WrongPage> = r.judged.wrong.iter().filter(|w| !r.same_page(&w.page, page)).cloned().collect();
            r.judged.wrong = kept;
            if wrong {
                r.judged.wrong.push(store::WrongPage { page: page.clone(), why: why.clone(), by: by.clone(), at: store::now() });
                let over = r.judged.wrong.len().saturating_sub(MOST_WRONG_PAGES);
                r.judged.wrong.drain(..over);
            }
        }
        if !what.is_empty() {
            r.what = what.clone();
            r.asked.clear();
            r.judged.named = true;
        }
        if !fields.is_empty() {
            r.fields = fields.clone();
            r.judged.fields = true;
        }
        if let Some(w) = writes {
            r.judged.writes = w;
            // The label the route is read back with (`store::relabel`), so a fetched route keeps every step's word.
            r.write = store::route_writes(r) || w;
        }
    })
    .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
    .ok_or((StatusCode::NOT_FOUND, "the route was deleted meanwhile".to_string()))?;
    let mut said = Vec::new();
    if let Some(page) = &page {
        said.push(if wrong { format!("wrong for {page}: {why}") } else { format!("right for {page}") });
    }
    if !what.is_empty() {
        said.push(format!("renamed from \"{}\"", route.what));
    }
    if !fields.is_empty() {
        said.push(format!("{} default fields", fields.len()));
    }
    match writes {
        Some(true) => said.push("changes the site: a write from now on".into()),
        Some(false) => said.push("doesn't change the site".into()),
        None => {}
    }
    store::log_activity(&store::Activity {
        at: store::now(),
        who: a.name.clone(),
        site: judged.site.clone(),
        what: format!("Judged {}", judged.what),
        kind: "judge".into(),
        result: if wrong { "wrong" } else { "right" }.into(),
        ms: None,
        unb: None,
        tx: None,
        note: Some(said.join("; ")),
    });
    let next = match (wrong, &page) {
        (true, Some(_)) => "unbrowse_do with your goal and this url now passes the route over: the node learns the page afresh, or opens it for your hands when loading it isn't enough. Drive it to what you want, and the call your steps send becomes the route.",
        (true, None) => "Kept: the route goes by its new name, so a goal in its old words no longer finds it. Give unbrowse_do a url to learn the route that does your goal.",
        (false, _) => "Kept: later calls of the route hand back these fields by default, and a page judged right is the route's again.",
    };
    Ok(json!({
        "route": route_json(&judged),
        "judged": {
            "wrong_pages": judged.judged.wrong.iter().map(|w| json!({ "page": w.page, "why": w.why })).collect::<Vec<_>>(),
            "named": judged.judged.named,
            "fields": if judged.judged.fields { judged.fields.clone() } else { Vec::new() },
            "writes": judged.judged.writes,
        },
        "next": next,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn do_judge_and_stake_gates_feedback_on_read_network_route_and_verdict_right() {
        let _home = store::scratch_home("judge-feedback-gate");
        let keys = unbrowse_core::MemoryStore::default();
        let id = unbrowse_core::load_or_create(&keys).unwrap();
        let (a, _) = crate::agents::create(&keys, "agent", 1.0, 30, 7788).unwrap();
        let node = Arc::new(Node {
            keys: Box::new(keys),
            identity: std::sync::RwLock::new(Some(Ok(crate::IdentityView { address: id.address.to_checksum(), created: true }))),
            info: crate::NodeInfo { name: "test".into(), version: "test".into(), api_port: 0, dev: true },
            walks: crate::learn::Walks::default(),
            chain: crate::chain::Chain::default(),
            chain_error: std::sync::Mutex::new(None),
            events: crate::api::Events::default(),
            net: std::sync::OnceLock::new(),
            share: crate::share::Share::default(),
        });
        let mut route: store::Route = serde_json::from_value(json!({
            "id": "net-route", "site": "shop.example", "what": "search items", "method": "GET", "path": "/api/items", "root": "https://shop.example/?q=lamps",
            "inputs": [{ "name": "q", "secret": false, "default": "lamps" }], "steps": 1, "browser_assisted": false, "write": false, "provisional": false, "learned_at": 1,
            "fetched": { "entry_id": format!("{:#x}", alloy::primitives::B256::repeat_byte(0x42)), "route_id": "net-route", "agent_id": "1", "content_id": "cid-1", "listed_as": "search items", "fetched_at": 1 },
            "graph": { "provisional": false, "steps": [{ "exchange": 0, "method": "GET", "status": 200, "url": "https://shop.example/api/items?q={q}", "needs_browser": false,
                "fields": [{ "loc": { "in": "query", "key": "q" }, "class": "input", "name": "q", "secret": false, "default": "lamps" }] }] }
        }))
        .unwrap();
        // Before any passing read (stats.passed == 0): verdict right keeps judgement without staking.
        store::save_route(&route).unwrap();
        let out = do_judge_and_stake(&node, &a, &json!({ "route_id": "net-route", "verdict": "right", "url": "https://shop.example/?q=lamps" })).await.unwrap();
        assert!(out["next"].as_str().unwrap().starts_with("Kept:"));

        // Another agent — even one with the same display name — that did NOT call this route cannot authorize feedback
        // staking even after stats.passed > 0.
        route.stats.passed_at(store::now());
        store::save_route(&route).unwrap();
        let mut other = a.clone();
        other.index = a.index + 1;
        assert_eq!(other.name, a.name);
        assert!(!agent_read_route(other.index, "net-route"));
        let out = do_judge_and_stake(&node, &other, &json!({ "route_id": "net-route", "verdict": "right", "url": "https://shop.example/?q=lamps" })).await.unwrap();
        assert!(out["next"].as_str().unwrap().starts_with("Kept:"));

        // After the judging agent itself read the network route: verdict right works by local route_id AND by the chain
        // entry_id returned on the first unbrowse_do network reply, while the same-name sibling agent remains unauthorized.
        note_agent_call(a.index, &route, true);
        assert!(agent_read_route(a.index, "net-route"));
        assert!(!agent_read_route(other.index, "net-route"));
        let entry_id = route.fetched.as_ref().unwrap().entry_id.clone();
        let out = do_judge_and_stake(&node, &a, &json!({ "route_id": entry_id, "verdict": "right" })).await.unwrap();
        assert_eq!(out["route"]["id"], "net-route");
        let out = do_judge_and_stake(&node, &a, &json!({ "route_id": "net-route", "verdict": "right", "url": "https://shop.example/?q=lamps" })).await.unwrap();
        assert!(out["judged"].is_object());

        // Remote/gateway keys and $0-cap local agents cannot trigger owner-wallet feedback staking even after reading a network route.
        let mut remote = a.clone();
        remote.index = a.index + 2;
        remote.gateway = Some("unbrowse.ai".into());
        note_agent_call(remote.index, &route, true);
        let out = do_judge_and_stake(&node, &remote, &json!({ "route_id": "net-route", "verdict": "right" })).await.unwrap();
        assert!(out["next"].as_str().unwrap().starts_with("Kept:"));

        let mut zero_cap = a.clone();
        zero_cap.index = a.index + 3;
        zero_cap.cap_usdc = 0.0;
        note_agent_call(zero_cap.index, &route, true);
        let out = do_judge_and_stake(&node, &zero_cap, &json!({ "route_id": "net-route", "verdict": "right" })).await.unwrap();
        assert!(out["next"].as_str().unwrap().starts_with("Kept:"));

        // Verdict wrong skips feedback_stake even after passing reads.
        let out = do_judge_and_stake(&node, &a, &json!({ "route_id": "net-route", "verdict": "wrong", "url": "https://shop.example/?q=lamps", "why": "stale data" })).await.unwrap();
        assert_eq!(out["judged"]["wrong_pages"].as_array().unwrap().len(), 1);
    }
}
