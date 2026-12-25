//! The challenge tool against a fake DevTools line: the page it reads, the steps it takes, the picture it keeps and what
//! it tells the agent, with the browser's door and its DevTools both served from this machine.

use super::*;

/// What the fake page says of itself, and the pictures and frames it serves.
#[derive(Clone, Default)]
struct Scene {
    /// What `READ_JS` answers on the page itself.
    top: Value,
    /// What `READ_JS` answers in a frame, by the context its isolated world was given.
    frames: Vec<(String, String, Value)>,
}

type Heard = Arc<Mutex<Vec<(String, Value)>>>;

fn doc(url: &str, title: &str, text: &str, html: &str) -> Value {
    json!({ "url": url, "title": title, "text": text, "html": html, "body": "", "cut": false, "answered": false, "shown": true })
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-picture";

/// A DevTools endpoint whose one tab shows `scene`, keeping every command it was sent.
fn devtools(scene: Scene) -> (String, Heard) {
    let heard: Heard = Arc::default();
    let kept = heard.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (kept, scene) = (kept.clone(), scene.clone());
            std::thread::spawn(move || {
                let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else { return };
                while let Ok(msg) = socket.read() {
                    let Ok(cmd) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else { continue };
                    let method = cmd["method"].as_str().unwrap_or_default().to_string();
                    kept.locked().push((method.clone(), cmd["params"].clone()));
                    let result = match method.as_str() {
                        "Target.attachToTarget" => json!({ "sessionId": "S1" }),
                        "Page.getLayoutMetrics" => json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": 40.0, "clientWidth": 900.0, "clientHeight": 600.0 } }),
                        "Page.captureScreenshot" => json!({ "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, PNG) }),
                        "Page.getFrameTree" => {
                            let kids: Vec<Value> = scene.frames.iter().map(|(id, url, _)| json!({ "frame": { "id": id, "url": url }, "childFrames": [] })).collect();
                            json!({ "frameTree": { "frame": { "id": "top" }, "childFrames": kids } })
                        }
                        "Page.createIsolatedWorld" => {
                            let id = cmd["params"]["frameId"].as_str().unwrap_or_default();
                            json!({ "executionContextId": scene.frames.iter().position(|(f, ..)| f == id).map_or(-1, |i| i as i64 + 100) })
                        }
                        "Runtime.evaluate" => {
                            let expression = cmd["params"]["expression"].as_str().unwrap_or_default();
                            let value = if let Some(c) = cmd["params"]["contextId"].as_i64() {
                                scene.frames[(c - 100) as usize].2.to_string()
                            } else if expression == READ_JS {
                                scene.top.to_string()
                            } else if expression.contains("location.href,title:document.title") {
                                json!({ "url": scene.top["url"], "title": scene.top["title"] }).to_string()
                            } else {
                                json!({ "texts": [], "unread": false }).to_string()
                            };
                            json!({ "result": { "type": "string", "value": value } })
                        }
                        _ => json!({}),
                    };
                    let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(json!({ "id": cmd["id"], "result": result }).to_string()));
                }
            });
        }
    });
    (format!("ws://127.0.0.1:{port}/devtools/browser/fake"), heard)
}

fn page_on(ws: &str) -> CdpPage {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let opened = rt.block_on(open(ws, "T1")).unwrap();
    CdpPage { rt, client: opened.client, session: opened.session, viewport: opened.viewport, url: opened.url, title: opened.title, told: None }
}

fn methods(heard: &Heard) -> Vec<String> {
    heard.locked().iter().map(|(m, _)| m.clone()).collect()
}

/// A site's browser: its door answers its DevTools address and its one tab for `session`, as the node's browser does.
#[cfg(unix)]
fn browser_for(site: &str, session: &str, ws: &str) {
    use std::io::{BufRead, Write};
    let path = crate::browse::door(site);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(path).unwrap();
    let (ws, tab) = (ws.to_string(), crate::browse::tab_of(session));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let ws = ws.clone();
            let tab = tab.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                let _ = std::io::BufReader::new(stream.try_clone().unwrap()).read_line(&mut line);
                let cmd: Value = serde_json::from_str(&line).unwrap_or_default();
                let data = match cmd["action"].as_str() {
                    Some("cdp_url") => json!({ "cdpUrl": ws }),
                    Some("tab_list") => json!({ "tabs": [{ "label": tab, "targetId": "T1", "url": "https://x.example/", "title": "x" }] }),
                    _ => json!({}),
                };
                let mut out = stream;
                let _ = writeln!(out, "{}", json!({ "success": true, "data": data }));
            });
        }
    });
}

const ASKING: &str = "<html><body><p>Please verify you are human</p></body></html>";

#[test]
fn a_page_that_asks_is_shown_as_a_picture_its_words_and_its_size() {
    let (ws, heard) = devtools(Scene { top: doc("https://shop.example/gate", "Gate", "Please verify you are human", ASKING), ..Default::default() });
    let mut page = page_on(&ws);
    let state = page.state().unwrap();
    assert!(state.asks_a_person);
    assert_eq!((state.url.as_str(), state.title.as_str()), ("https://shop.example/gate", "Gate"));
    assert!(state.text.contains("verify you are human"));
    let shot = page.shot().unwrap();
    assert_eq!(shot.png, PNG);
    assert_eq!((shot.w, shot.h), (900.0, 600.0), "the picture is of the tab's own size");
    let clip = heard.locked().iter().find(|(m, _)| m == "Page.captureScreenshot").unwrap().1["clip"].clone();
    assert_eq!(clip["y"], 40.0, "clipped where the tab is scrolled to");
}

#[test]
fn a_picture_the_browser_does_not_send_is_an_error_not_an_empty_picture() {
    // A DevTools line that answers a screenshot with no data.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else { return };
                while let Ok(msg) = socket.read() {
                    let Ok(cmd) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else { continue };
                    let result = if cmd["method"] == "Target.attachToTarget" { json!({ "sessionId": "S1" }) } else { json!({}) };
                    let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(json!({ "id": cmd["id"], "result": result }).to_string()));
                }
            });
        }
    });
    let mut page = page_on(&format!("ws://127.0.0.1:{port}/x"));
    assert_eq!(page.shot().unwrap_err(), "the browser took no picture");
    assert_eq!(page.state().unwrap_err(), "the page said nothing");
}

#[test]
fn every_hand_step_reaches_the_browser_as_the_events_a_hand_makes() {
    let (ws, heard) = devtools(Scene::default());
    let mut page = page_on(&ws);
    take(&mut page, &Act::Click(10.0, 20.0)).unwrap();
    let kinds = |heard: &Heard| -> Vec<String> {
        heard.locked().iter().filter(|(m, _)| m == "Input.dispatchMouseEvent").map(|(_, p)| p["type"].as_str().unwrap().to_string()).collect()
    };
    assert_eq!(kinds(&heard), ["mouseMoved", "mousePressed", "mouseReleased"]);
    heard.locked().clear();
    take(&mut page, &Act::Drag((0.0, 5.0), (80.0, 5.0))).unwrap();
    let moves: Vec<Value> = heard.locked().iter().filter(|(_, p)| p["type"] == "mouseMoved").map(|(_, p)| p["x"].clone()).collect();
    assert_eq!(moves.len(), 9, "one move to the start and eight stepped ones");
    assert_eq!(moves.last().unwrap(), &json!(80.0), "the last step is where the drag ends");
    assert_eq!(kinds(&heard).last().unwrap(), "mouseReleased");
    heard.locked().clear();
    take(&mut page, &Act::Type("abc".into())).unwrap();
    assert_eq!(heard.locked()[0], ("Input.insertText".to_string(), json!({ "text": "abc" })));
    heard.locked().clear();
    take(&mut page, &Act::Press("Enter".into())).unwrap();
    {
        let h = heard.locked();
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].1["type"].as_str(), h[0].1["text"].as_str()), (Some("keyDown"), Some("\r")), "Enter types its return");
        assert_eq!(h[1].1["type"], "keyUp");
    }
    heard.locked().clear();
    take(&mut page, &Act::Press("Tab".into())).unwrap();
    assert_eq!(heard.locked()[0].1["type"], "rawKeyDown", "a key with no text is a raw key");
    assert_eq!(heard.locked()[0].1["windowsVirtualKeyCode"], 9);
    heard.locked().clear();
    take(&mut page, &Act::Wait(5)).unwrap();
    take(&mut page, &Act::Done).unwrap();
    assert!(heard.locked().is_empty(), "a wait and done send the page nothing");
}

#[test]
fn a_key_the_node_does_not_press_is_refused_before_the_page_hears_it() {
    let (ws, heard) = devtools(Scene::default());
    let mut page = page_on(&ws);
    let why = take(&mut page, &Act::Press("F5".into())).unwrap_err();
    assert!(why.contains("Enter, Tab, Escape or Backspace") && why.contains("F5"), "{why}");
    assert!(!methods(&heard).iter().any(|m| m == "Input.dispatchKeyEvent"));
}

#[test]
fn a_check_drawn_in_a_frame_of_the_site_is_read_with_the_page_and_a_hidden_frame_is_not() {
    let top = doc("https://www.shop.example/s", "Search", "Search results", "<html><body><h1>Search results</h1></body></html>");
    let shown = doc("https://guard.shop.example/hold", "", "We need to check if you are a robot.", ASKING);
    let hidden = json!({ "url": "https://ads.shop.example/slot", "title": "", "text": "i am not a robot", "html": ASKING, "body": "", "cut": false, "answered": false, "shown": false });
    let (ws, heard) = devtools(Scene {
        top,
        frames: vec![
            ("F1".into(), "https://guard.shop.example/hold".into(), shown),
            ("F2".into(), "https://ads.shop.example/slot".into(), hidden),
            ("F3".into(), "https://other.example/widget".into(), doc("https://other.example/widget", "", "other site", "")),
        ],
    });
    let mut page = page_on(&ws);
    let state = page.state().unwrap();
    assert!(state.asks_a_person, "the shown frame of the site holds the check");
    assert!(state.text.contains("Search results") && state.text.contains("We need to check if you are a robot."));
    assert!(!state.text.contains("other site"), "another site's frame is not read here");
    let worlds = heard.locked().iter().filter(|(m, _)| m == "Page.createIsolatedWorld").count();
    assert_eq!(worlds, 2, "a world per frame of the site, none for another site's");
}

#[test]
fn a_page_with_no_address_has_no_frames_to_read() {
    let (ws, heard) = devtools(Scene { top: doc("not a url", "", "hello", ""), ..Default::default() });
    let mut page = page_on(&ws);
    let state = page.state().unwrap();
    assert!(!state.asks_a_person);
    assert!(!methods(&heard).iter().any(|m| m == "Page.getFrameTree"));
}

#[test]
fn what_a_page_paints_is_read_for_the_secret_guard() {
    let (ws, _) = devtools(Scene::default());
    let page = page_on(&ws);
    let shown = page.shown("shop.example").expect("the page said what it paints");
    assert!(shown.texts.is_empty() && !shown.unread);
}

#[test]
fn the_steps_taken_are_kept_per_page_and_bounded() {
    let (site, session) = ("said-bound.example", "1:said");
    assert!(said(site, session).is_empty());
    for i in 0..(SAID_MOST + 5) {
        note(site, session, format!("step {i}"));
    }
    let all = said(site, session);
    assert_eq!(all.len(), SAID_MOST, "the oldest steps are let go");
    assert_eq!(all.first().unwrap(), "step 5");
    assert_eq!(all.last().unwrap(), &format!("step {}", SAID_MOST + 4));
    assert!(said(site, "1:another").is_empty(), "another session's page has its own steps");
    forget(site, session);
    assert!(said(site, session).is_empty());
}

#[test]
fn a_challenge_with_no_page_open_says_so() {
    let _home = crate::store::scratch_home("challenge-nopage");
    let why = look("agent", "", "never-browsed", "").unwrap_err();
    assert!(why.contains("no page is open"), "{why}");
    let why = batch("agent", "", "never-browsed", vec![Act::Click(1.0, 1.0)]).unwrap_err();
    assert!(why.contains("no page is open"), "{why}");
}

#[test]
fn a_site_whose_browser_is_not_open_is_told_it_opens_when_an_agent_browses() {
    let _home = crate::store::scratch_home("challenge-nobrowser");
    for said in [look("agent", "closed.example", "1:c", ""), act("agent", "closed.example", "1:c", Act::Click(1.0, 1.0)), act_quick("agent", "closed.example", "1:c", Act::Click(1.0, 1.0)), batch("agent", "closed.example", "1:c", vec![Act::Done])] {
        let why = said.unwrap_err();
        assert!(why.contains("closed.example's browser isn't open"), "{why}");
    }
}

#[cfg(unix)]
#[test]
fn a_look_at_a_page_that_asks_keeps_its_picture_and_tells_what_it_said() {
    let _home = crate::store::scratch_home("c-asks");
    let (ws, heard) = devtools(Scene { top: doc("https://ask-look.example/gate", "Gate", "Please verify you are human", ASKING), ..Default::default() });
    browser_for("ask-look.example", "1:look", &ws);
    let reply = look("agent", "ask-look.example", "1:look", "").unwrap();
    assert_eq!(reply["asks"], true);
    assert_eq!(reply["site"], "ask-look.example");
    assert_eq!((reply["w"].as_f64(), reply["h"].as_f64(), reply["mime"].as_str()), (Some(900.0), Some(600.0), Some("image/png")));
    assert!(reply["note"].is_null());
    let path = reply["image"].as_str().unwrap();
    assert_eq!(picture(path).as_deref(), Some(PNG), "the picture on disk is the browser's");
    assert!(methods(&heard).iter().any(|m| m == "Page.captureScreenshot"));
    assert_eq!(reply["said"], json!([]));
}

#[cfg(unix)]
#[test]
fn a_look_at_a_page_that_asks_nobody_takes_no_picture() {
    let _home = crate::store::scratch_home("c-plain");
    let (ws, heard) = devtools(Scene { top: doc("https://plain-look.example/", "Home", "Welcome home", "<html><body>Welcome home</body></html>"), ..Default::default() });
    browser_for("plain-look.example", "1:plain", &ws);
    let reply = look("agent", "plain-look.example", "1:plain", "").unwrap();
    assert_eq!(reply["asks"], false);
    assert!(reply["image"].is_null());
    assert!(reply["note"].as_str().unwrap().contains("doesn't ask for a person"));
    assert_eq!(reply["text"], "Welcome home");
    assert!(!methods(&heard).iter().any(|m| m == "Page.captureScreenshot"), "no camera on a page that asks nobody");
}

#[cfg(unix)]
#[test]
fn a_step_is_remembered_and_shown_back_and_done_on_a_passed_page_forgets_them() {
    let _home = crate::store::scratch_home("c-steps");
    let (ws, heard) = devtools(Scene { top: doc("https://steps.example/", "Home", "All clear", "<html><body>All clear</body></html>"), ..Default::default() });
    browser_for("steps.example", "1:steps", &ws);
    let reply = act("agent", "steps.example", "1:steps", Act::Click(30.0, 40.0)).unwrap();
    assert_eq!(reply["said"], json!(["clicked (30,40)"]));
    assert!(heard.locked().iter().any(|(m, p)| m == "Input.dispatchMouseEvent" && p["type"] == "mousePressed" && p["x"] == 30.0 && p["y"] == 40.0));
    let reply = act("agent", "steps.example", "1:steps", Act::Press("F9".into())).unwrap();
    let said = reply["said"].as_array().unwrap();
    assert_eq!(said.len(), 2);
    assert!(said[1].as_str().unwrap().starts_with("pressed F9 failed: "), "a step that failed is told as failed: {said:?}");
    let reply = act("agent", "steps.example", "1:steps", Act::Done).unwrap();
    assert_eq!(reply["asks"], false);
    assert!(said_after_done("steps.example", "1:steps"), "the page passed, so what was tried on it is forgotten");
    assert_eq!(reply["said"].as_array().unwrap().len(), 3, "done itself is in the reply that closes the page");
}

fn said_after_done(site: &str, session: &str) -> bool {
    said(site, session).is_empty()
}

#[cfg(unix)]
#[test]
fn done_on_a_page_that_still_asks_keeps_the_steps() {
    let _home = crate::store::scratch_home("c-done");
    let (ws, _) = devtools(Scene { top: doc("https://still.example/gate", "Gate", "Please verify you are human", ASKING), ..Default::default() });
    browser_for("still.example", "1:still", &ws);
    act("agent", "still.example", "1:still", Act::Click(1.0, 2.0)).unwrap();
    let reply = act("agent", "still.example", "1:still", Act::Done).unwrap();
    assert_eq!(reply["asks"], true);
    assert_eq!(said("still.example", "1:still").len(), 2, "a page that still asks keeps its history");
    forget("still.example", "1:still");
}

#[cfg(unix)]
#[test]
fn a_quick_step_takes_no_picture_and_reads_no_page() {
    let _home = crate::store::scratch_home("c-quick");
    let (ws, heard) = devtools(Scene { top: doc("https://quick.example/gate", "Gate", "Please verify you are human", ASKING), ..Default::default() });
    browser_for("quick.example", "1:quick", &ws);
    let reply = act_quick("agent", "quick.example", "1:quick", Act::Click(7.0, 8.0)).unwrap();
    assert_eq!(reply["quick"], true);
    assert!(reply["asks"].is_null(), "a quick reply says what was done, not what the page shows");
    assert_eq!(reply["said"], json!(["clicked (7,8)"]));
    let sent = methods(&heard);
    assert!(sent.iter().any(|m| m == "Input.dispatchMouseEvent"));
    assert!(!sent.iter().any(|m| m == "Page.captureScreenshot" || m == "Page.getFrameTree"), "{sent:?}");
    forget("quick.example", "1:quick");
}

#[cfg(unix)]
#[test]
fn a_batch_lands_every_step_on_one_attachment_and_tells_each_one_that_failed() {
    let _home = crate::store::scratch_home("c-batch");
    let (ws, heard) = devtools(Scene { top: doc("https://batch.example/gate", "Gate", "grid", ASKING), ..Default::default() });
    browser_for("batch.example", "1:batch", &ws);
    let steps = vec![Act::Click(10.0, 10.0), Act::Press("Home".into()), Act::Click(20.0, 20.0)];
    let reply = batch("agent", "batch.example", "1:batch", steps).unwrap();
    assert_eq!(reply["batched"], 3);
    assert_eq!(reply["quick"], true);
    assert!(reply["asks"].is_null());
    let done = reply["said"].as_array().unwrap();
    assert_eq!(done[0], "clicked (10,10)");
    assert!(done[1].as_str().unwrap().starts_with("pressed Home failed: "), "{done:?}");
    assert_eq!(done[2], "clicked (20,20)", "a step that failed doesn't stop the ones after it");
    let attaches = methods(&heard).iter().filter(|m| *m == "Target.attachToTarget").count();
    assert_eq!(attaches, 1, "one browser attachment for the whole batch");
    assert_eq!(said("batch.example", "1:batch").len(), 3);
    forget("batch.example", "1:batch");
}

#[cfg(unix)]
#[test]
fn a_challenge_on_a_site_with_no_open_tab_for_the_session_says_so() {
    let _home = crate::store::scratch_home("c-notab");
    let (ws, _) = devtools(Scene::default());
    browser_for("notab.example", "1:has-tab", &ws);
    let why = look("agent", "notab.example", "1:other-session", "").unwrap_err();
    assert!(why.contains("the session's tab isn't open"), "{why}");
}

/// A DevTools line for a solve: the page's main world (1) shows no check, a frame's (2) holds one, and the frame's
/// isolated world (3) is not where the widget's code runs. It keeps each evaluation and the context it ran in.
fn solve_devtools(frame_check: Value, handed: Value) -> (String, Heard) {
    solve_devtools_sending(frame_check, handed, Vec::new())
}

/// [`solve_devtools`] whose page, once the token is handed over, sends `events` (network events on its line).
fn solve_devtools_sending(frame_check: Value, handed: Value, events: Vec<Value>) -> (String, Heard) {
    let heard: Heard = Arc::default();
    let kept = heard.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (kept, frame_check, handed, events) = (kept.clone(), frame_check.clone(), handed.clone(), events.clone());
            std::thread::spawn(move || {
                let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else { return };
                let mut landed_asked = 0;
                let send = |socket: &mut tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>, v: Value| {
                    let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(v.to_string()));
                };
                while let Ok(msg) = socket.read() {
                    let Ok(cmd) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else { continue };
                    let method = cmd["method"].as_str().unwrap_or_default().to_string();
                    kept.locked().push((method.clone(), cmd["params"].clone()));
                    if method == "Runtime.enable" {
                        for (id, frame, default) in [(1, "top", true), (2, "F1", true), (3, "F1", false)] {
                            let context = json!({ "id": id, "auxData": { "frameId": frame, "isDefault": default } });
                            send(&mut socket, json!({ "method": "Runtime.executionContextCreated", "params": { "context": context }, "sessionId": "S1" }));
                        }
                    }
                    let result = match method.as_str() {
                        "Target.attachToTarget" => json!({ "sessionId": "S1" }),
                        "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "top" }, "childFrames": [{ "frame": { "id": "F1" } }] } }),
                        "Network.getAllCookies" => json!({ "cookies": [
                            { "name": "x5sec", "value": "the-pass", "domain": ".shop.example", "expires": 1_900_000_000.0 },
                            { "name": "sid", "value": "s", "domain": "www.shop.example", "expires": -1.0 },
                            { "name": "other", "value": "o", "domain": "elsewhere.example", "expires": 1_900_000_000.0 },
                        ] }),
                        "Runtime.evaluate" => {
                            let expression = cmd["params"]["expression"].as_str().unwrap_or_default();
                            let value = if expression == crate::solver::find_js() {
                                match cmd["params"]["contextId"].as_i64() {
                                    Some(2) => frame_check.clone(),
                                    _ => json!({ "url": "https://www.shop.example/", "key": null, "fields": [] }),
                                }
                            } else if expression.starts_with(crate::solver::HAND_JS) {
                                for e in &events {
                                    send(&mut socket, e.clone());
                                }
                                handed.clone()
                            } else if expression == LANDED_JS {
                                // The page is still the check when first asked, and has moved on, loaded, when asked again.
                                landed_asked += 1;
                                let at = if landed_asked > 1 { "https://www.shop.example/results" } else { "https://www.shop.example/" };
                                send(&mut socket, json!({ "id": cmd["id"], "result": { "result": { "type": "string", "value": json!({ "url": at, "ready": true }).to_string() } } }));
                                continue;
                            } else {
                                json!({ "url": "https://www.shop.example/", "title": "x" })
                            };
                            json!({ "result": { "type": "string", "value": value.to_string() } })
                        }
                        _ => json!({}),
                    };
                    send(&mut socket, json!({ "id": cmd["id"], "result": result }));
                }
            });
        }
    });
    (format!("ws://127.0.0.1:{port}/devtools/browser/fake"), heard)
}

/// A DevTools line for a page that shows nothing until its own script draws it: `FIND_JS` finds no check before the
/// page is loaded again with the hook in place, `window.__ub_check` holds what the widget was told after it, and the
/// check `rendered` describes is found then. Keeps every command it was sent.
fn solve_devtools_after_a_reload(rendered: Value, handed: Value) -> (String, Heard) {
    solve_devtools_after_a_reload_at("https://guard.example/verify?x=1", "Please verify you are human to continue.", "", rendered, handed)
}

/// [`solve_devtools_after_a_reload`] with the page's own address, words and markup passed in, for a challenge redirect
/// whose DOM is only a logo.
fn solve_devtools_after_a_reload_at(at: &'static str, text: &'static str, html: &'static str, rendered: Value, handed: Value) -> (String, Heard) {
    let heard: Heard = Arc::default();
    let kept = heard.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (kept, rendered, handed) = (kept.clone(), rendered.clone(), handed.clone());
            std::thread::spawn(move || {
                let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else { return };
                let mut reloaded = false;
                let mut hook_polls = 0u32;
                let send = |socket: &mut tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>, v: Value| {
                    let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(v.to_string()));
                };
                while let Ok(msg) = socket.read() {
                    let Ok(cmd) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else { continue };
                    let method = cmd["method"].as_str().unwrap_or_default().to_string();
                    kept.locked().push((method.clone(), cmd["params"].clone()));
                    if method == "Runtime.enable" {
                        let context = json!({ "id": 1, "auxData": { "frameId": "top", "isDefault": true } });
                        send(&mut socket, json!({ "method": "Runtime.executionContextCreated", "params": { "context": context }, "sessionId": "S1" }));
                    }
                    if method == "Page.reload" {
                        reloaded = true;
                    }
                    let result = match method.as_str() {
                        "Target.attachToTarget" => json!({ "sessionId": "S1" }),
                        "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "top" } } }),
                        "Network.getAllCookies" => json!({ "cookies": [] }),
                        "Runtime.evaluate" => {
                            let expression = cmd["params"]["expression"].as_str().unwrap_or_default().to_string();
                            if expression == "!!window.__ub_check" {
                                if reloaded {
                                    hook_polls += 1;
                                }
                                json!({ "result": { "type": "boolean", "value": reloaded && hook_polls >= 2 } })
                            } else if expression == crate::solver::find_js() {
                                let value = if reloaded { rendered.clone() } else { json!({ "url": "https://guard.example/verify?x=1", "key": null, "fields": [] }) };
                                json!({ "result": { "type": "string", "value": value.to_string() } })
                            } else if expression.starts_with(crate::solver::HAND_JS) {
                                json!({ "result": { "type": "string", "value": handed.to_string() } })
                            } else if expression == LANDED_JS {
                                json!({ "result": { "type": "string", "value": json!({ "url": "https://guard.example/results", "ready": true }).to_string() } })
                            } else {
                                let doc = json!({ "url": at, "title": "Just a moment", "text": text, "html": html, "body": "", "cut": false, "answered": false, "shown": true });
                                json!({ "result": { "type": "string", "value": doc.to_string() } })
                            }
                        }
                        _ => json!({}),
                    };
                    send(&mut socket, json!({ "id": cmd["id"], "result": result }));
                }
            });
        }
    });
    (format!("ws://127.0.0.1:{port}/devtools/browser/fake"), heard)
}

/// A solver that answers one task with `token`, keeping the createTask body it was sent.
fn token_solver(token: &'static str) -> (String, Arc<Mutex<Option<Value>>>) {
    use std::io::{Read, Write};
    let asked: Arc<Mutex<Option<Value>>> = Arc::default();
    let kept = asked.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let mut buf = vec![0u8; 65536];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = if req.contains("POST /createTask") {
                *kept.locked() = req.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str(b).ok());
                r#"{"errorId":0,"taskId":5}"#.to_string()
            } else {
                format!(r#"{{"errorId":0,"status":"ready","solution":{{"gRecaptchaResponse":"{token}"}}}}"#)
            };
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (url, asked)
}

/// A check drawn in a frame of the page is found there, its task names that frame's document and key, and the token
/// is handed over in the frame's main world, where the widget's callback is, never its isolated world.
#[test]
fn a_solve_finds_the_check_in_its_frame_and_hands_the_token_over_where_the_widget_runs() {
    let check = json!({ "url": "https://guard.shop.example/punish?x=1", "key": "6LeKEY", "action": null, "fields": ["g-recaptcha-response"], "enterprise": false, "invisible": false });
    let (ws, heard) = solve_devtools(check, json!({ "filled": 1, "called": 1, "submitted": false }));
    let (url, asked) = token_solver("0cAFtoken");
    let mut page = page_on(&ws);
    let line = page.solve_with(Some(crate::solver::at(&url, "k"))).unwrap();
    assert!(line.contains("1 field") && line.contains("callback"), "{line}");
    let task = asked.locked().clone().expect("a createTask was sent")["task"].clone();
    assert_eq!((task["type"].as_str(), task["websiteURL"].as_str(), task["websiteKey"].as_str()), (Some("RecaptchaV2TaskProxyless"), Some("https://guard.shop.example/punish?x=1"), Some("6LeKEY")));
    let hand = heard.locked().iter().find(|(m, p)| m == "Runtime.evaluate" && p["expression"].as_str().is_some_and(|e| e.starts_with(crate::solver::HAND_JS))).map(|(_, p)| p.clone()).expect("the token was handed over");
    assert_eq!(hand["contextId"], 2, "in the frame's main world");
    assert!(hand["expression"].as_str().unwrap().ends_with("(\"0cAFtoken\")"), "with the solver's token");
    let waits = heard.locked().iter().filter(|(m, p)| m == "Runtime.evaluate" && p["expression"] == LANDED_JS).count();
    assert_eq!(waits, 2, "the solve waits for the page to leave the check: asked until it has moved on and loaded, and no more");
}

/// A page that draws its widget from its own script is read by loading it again with the hook in place: what the page
/// told the widget (its key, `cData`, `chlPageData`, the action) is the check, the task carries those values, and the
/// token goes to the widget's own callback rather than into a field the page never had.
#[test]
fn a_check_drawn_by_the_pages_own_script_is_read_after_a_reload_with_the_hook_in_place() {
    let rendered = json!({ "url": "https://guard.example/verify?x=1", "key": "0x4AAAKEY", "action": "managed", "data": "80001aa1", "pagedata": "3gAFo2l", "fields": [], "turnstile": true });
    let (ws, heard) = solve_devtools_after_a_reload(rendered, json!({ "filled": 0, "called": 1, "submitted": false }));
    let (url, asked) = token_solver("0cAFtoken");
    let line = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k"))).unwrap();
    assert!(line.contains("own callback"), "the widget's callback is the hand-over: {line}");
    // The page was loaded again with the hook in place, which is the only way its render call is read.
    let sent = heard.locked();
    assert!(sent.iter().any(|(m, p)| m == "Page.addScriptToEvaluateOnNewDocument" && p["source"] == crate::solver::hook_js()), "the hook went in before the page's own scripts");
    assert!(sent.iter().any(|(m, _)| m == "Page.reload"), "the page was loaded again with it");
    let task = asked.locked().clone().expect("a createTask was sent")["task"].clone();
    assert_eq!(
        (task["type"].as_str(), task["websiteKey"].as_str(), task["action"].as_str(), task["data"].as_str(), task["pagedata"].as_str()),
        (Some("TurnstileTaskProxyless"), Some("0x4AAAKEY"), Some("managed"), Some("80001aa1"), Some("3gAFo2l")),
        "a challenge page's own values reach the solver: {task}"
    );
}

/// A challenge redirect whose DOM is only a logo or an empty shell still asks, so the page is loaded again with the
/// hook in place and the widget's render call (key, action, callback) is read and handed a token.
#[test]
fn a_challenge_address_with_an_empty_shell_still_reloads_with_the_hook_and_solves() {
    let rendered = json!({ "url": "https://www.instagram.com/auth_platform/recaptcha/?apc=abc", "key": "6LeIG", "action": "login", "fields": [], "recaptcha": true });
    let (ws, heard) = solve_devtools_after_a_reload_at(
        "https://www.instagram.com/auth_platform/recaptcha/?apc=abc",
        "",
        "<html><body><img alt=\"Meta\"></body></html>",
        rendered,
        json!({ "filled": 0, "called": 1, "submitted": false }),
    );
    let (url, asked) = token_solver("0cAFtoken");
    let line = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k"))).unwrap();
    assert!(line.contains("own callback"), "the widget's callback is the hand-over: {line}");
    let sent = heard.locked();
    assert!(sent.iter().any(|(m, p)| m == "Page.addScriptToEvaluateOnNewDocument" && p["source"] == crate::solver::hook_js()), "the hook went in before the page's own scripts");
    assert!(sent.iter().any(|(m, _)| m == "Page.reload"), "the page was loaded again with it");
    let task = asked.locked().clone().expect("a createTask was sent")["task"].clone();
    assert_eq!((task["type"].as_str(), task["websiteURL"].as_str(), task["websiteKey"].as_str()), (Some("RecaptchaV2TaskProxyless"), Some("https://www.instagram.com/auth_platform/recaptcha/?apc=abc"), Some("6LeIG")));
}

/// The node state reads an explicit challenge address as asking a person even when its DOM says nothing, so the
/// automatic solve step and the agent's look do not skip it as `asks: false`.
#[test]
fn a_challenge_address_reads_as_asking_even_with_an_empty_dom() {
    let (ws, _) = devtools(Scene {
        top: doc("https://www.instagram.com/auth_platform/recaptcha/?apc=abc", "Instagram", "", "<html><body><img alt=\"Meta\"></body></html>"),
        ..Default::default()
    });
    let mut page = page_on(&ws);
    let state = page.state().unwrap();
    assert!(state.asks_a_person, "an explicit challenge endpoint asks a person even with no checkbox in the DOM");
}

/// A page that says it asks nobody, at an address that is not a check endpoint, is not loaded again with the hook or
/// sent to the solver: a reload would lose whatever work the node was doing on an ordinary page.
#[test]
fn a_non_challenge_page_with_asks_false_is_never_reloaded_or_solved() {
    let (ws, heard) = solve_devtools_after_a_reload_at(
        "https://shop.example/products",
        "",
        "<html><body><img alt=\"Shop\"></body></html>",
        json!({}),
        json!({ "filled": 1, "called": 0, "submitted": false }),
    );
    let (url, asked) = token_solver("0cAFtoken");
    let mut page = page_on(&ws);
    assert!(!page.state().unwrap().asks_a_person);
    let why = page.solve_with(Some(crate::solver::at(&url, "k"))).unwrap_err();
    assert!(why.contains("no check the solver answers"), "{why}");
    let sent = heard.locked();
    assert!(!sent.iter().any(|(m, _)| m == "Page.addScriptToEvaluateOnNewDocument"), "the hook was not installed");
    assert!(!sent.iter().any(|(m, _)| m == "Page.reload"), "the page was not loaded again");
    assert!(asked.locked().is_none(), "the solver was not asked");
    assert!(!reply_needs_solver(&json!({ "url": "https://shop.example/products", "asks": false })), "an ordinary page that says it asks nobody needs no solve");
    assert!(!reply_needs_solver(&json!({ "url": "https://challenger.example/", "asks": false })), "a host name containing a check word is not a challenge endpoint");
    assert!(reply_needs_solver(&json!({ "url": "https://www.instagram.com/auth_platform/recaptcha/?apc=abc", "asks": false })), "an explicit challenge endpoint still needs the solver even with an empty DOM");
    assert!(reply_needs_solver(&json!({ "url": "https://shop.example/products", "asks": true })), "a page that says it asks needs the solver");
    assert!(reply_needs_solver(&json!({ "url": "https://shop.example/products", "asks": null })), "a page that does not say needs the solver");
}

/// With no check on the page, or no solver, a solve says which and hands nothing over; a token that reached no field
/// is no pass.
#[test]
fn a_solve_with_no_check_no_solver_or_no_field_says_so() {
    let none = json!({ "url": "https://www.shop.example/", "key": null, "fields": [] });
    let (ws, _) = solve_devtools(none, json!({}));
    let why = page_on(&ws).solve_with(Some(crate::solver::at("http://127.0.0.1:9", "k"))).unwrap_err();
    assert!(why.contains("no check the solver answers"), "{why}");

    let check = json!({ "url": "https://guard.shop.example/punish", "key": "6LeKEY", "fields": ["g-recaptcha-response"] });
    let (ws, heard) = solve_devtools(check.clone(), json!({}));
    let why = page_on(&ws).solve_with(None).unwrap_err();
    assert!(why.contains("no captcha solver"), "{why}");
    assert!(!heard.locked().iter().any(|(_, p)| p["expression"].as_str().is_some_and(|e| e.starts_with(crate::solver::HAND_JS))), "nothing handed over");

    let (ws, _) = solve_devtools(check, json!({ "filled": 0, "called": 0, "submitted": false }));
    let (url, _) = token_solver("0cAFtoken");
    let why = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k"))).unwrap_err();
    assert!(why.contains("no field"), "{why}");
}

/// The request the page sends with the token, whose answer sets the site's pass, is kept as the site's redemption
/// (`redeem`): the page's own request after the hand-over, as a shop's check sent it on 2026-11-25.
#[test]
fn a_solve_keeps_the_request_that_redeemed_the_token() {
    crate::store::scratch_home("solve-keeps-the-redemption");
    let captured: Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/checks/redeemed.json")).unwrap()).unwrap();
    let check_url = captured["check"].as_str().unwrap().to_string();
    let body = captured["body"].as_str().unwrap().replace("TOKEN-THE-SOLVER-GAVE", "0cAFtoken-for-this-solve");
    let request = json!({ "method": "POST", "url": captured["url"], "headers": { "Content-Type": captured["content_type"] }, "postData": body });
    let set = captured["set_cookie"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>().join("\n");
    let events = vec![
        json!({ "method": "Network.requestWillBeSent", "params": { "requestId": "r9", "request": request }, "sessionId": "S1" }),
        json!({ "method": "Network.requestWillBeSent", "params": { "requestId": "r8", "request": { "method": "GET", "url": "https://www.lazada.sg/x.js", "headers": {} } }, "sessionId": "S1" }),
        json!({ "method": "Network.responseReceivedExtraInfo", "params": { "requestId": "r9", "headers": { "set-cookie": set } }, "sessionId": "S1" }),
    ];
    let check = json!({ "url": check_url, "key": "6LeKEY", "fields": ["g-recaptcha-response"], "enterprise": true });
    let (ws, _) = solve_devtools_sending(check, json!({ "filled": 1, "called": 1, "submitted": false }), events);
    let (url, _) = token_solver("0cAFtoken-for-this-solve");
    let line = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k"))).unwrap();
    assert!(line.contains("the request that redeemed it (POST validate) is kept"), "{line}");
    let kept = crate::redeem::load("lazada.sg");
    assert_eq!((kept.len(), kept[0].to.as_str(), kept[0].earns.as_slice()), (1, "validate", &["x5sec".to_string()][..]));
}

/// The cookies the node's browser holds for a site are read with when each runs out; another site's are left out, and a
/// cookie that ends with the session says no end.
#[test]
fn the_browsers_cookies_for_a_site_are_read_with_their_ends() {
    let (ws, _) = solve_devtools(json!({}), json!({}));
    let mut cookies = page_on(&ws).cookies_of("shop.example");
    cookies.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(cookies, vec![("sid".to_string(), "s".to_string(), None), ("x5sec".to_string(), "the-pass".to_string(), Some(1_900_000_000.0))]);
}

/// The node's proxy pins are global: the wall tests hold this while they set them.
static PINS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A DevTools line for a page that shows no widget but a wall: its own markup is Cloudflare's interstitial, and the
/// page moves on once the pass is set. Keeps every command it was sent.
fn wall_devtools() -> (String, Heard) {
    let heard: Heard = Arc::default();
    let kept = heard.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let kept = kept.clone();
            std::thread::spawn(move || {
                let Ok(mut socket) = tokio_tungstenite::tungstenite::accept(stream) else { return };
                let send = |socket: &mut tokio_tungstenite::tungstenite::WebSocket<std::net::TcpStream>, v: Value| {
                    let _ = socket.send(tokio_tungstenite::tungstenite::Message::text(v.to_string()));
                };
                while let Ok(msg) = socket.read() {
                    let Ok(cmd) = serde_json::from_str::<Value>(msg.to_text().unwrap_or_default()) else { continue };
                    let method = cmd["method"].as_str().unwrap_or_default().to_string();
                    kept.locked().push((method.clone(), cmd["params"].clone()));
                    if method == "Runtime.enable" {
                        let context = json!({ "id": 1, "auxData": { "frameId": "top", "isDefault": true } });
                        send(&mut socket, json!({ "method": "Runtime.executionContextCreated", "params": { "context": context }, "sessionId": "S1" }));
                    }
                    let result = match method.as_str() {
                        "Target.attachToTarget" => json!({ "sessionId": "S1" }),
                        "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "top" } } }),
                        "Runtime.evaluate" => {
                            let expression = cmd["params"]["expression"].as_str().unwrap_or_default();
                            let value = if expression == READ_JS {
                                doc("https://shop.example/punish", "Just a moment...", "Shop", "<html><body>Shop</body></html>").to_string()
                            } else if expression == crate::solver::find_js() {
                                json!({ "url": "https://shop.example/punish", "key": null, "fields": [] }).to_string()
                            } else if expression == "document.documentElement.outerHTML" {
                                r#"<html><head><title>Just a moment...</title></head><body><script>window._cf_chl_opt={cvId:'3'};</script></body></html>"#.to_string()
                            } else if expression == "location.href" {
                                "https://shop.example/punish".to_string()
                            } else if expression == "navigator.userAgent" {
                                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36".to_string()
                            } else if expression == LANDED_JS {
                                json!({ "url": "https://shop.example/after", "ready": true }).to_string()
                            } else {
                                json!({ "url": "https://shop.example/punish", "title": "x" }).to_string()
                            };
                            json!({ "result": { "type": "string", "value": value } })
                        }
                        _ => json!({}),
                    };
                    send(&mut socket, json!({ "id": cmd["id"], "result": result }));
                }
            });
        }
    });
    (format!("ws://127.0.0.1:{port}/devtools/browser/fake"), heard)
}

/// A solver that answers a wall with the cookies it earned, keeping the createTask body it was sent.
fn cookie_solver(cookies: Value) -> (String, Arc<Mutex<Option<Value>>>) {
    use std::io::{Read, Write};
    let asked: Arc<Mutex<Option<Value>>> = Arc::default();
    let kept = asked.clone();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let mut buf = vec![0u8; 65536];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = if req.contains("POST /createTask") {
                *kept.locked() = req.split("\r\n\r\n").nth(1).and_then(|b| serde_json::from_str(b).ok());
                r#"{"errorId":0,"taskId":"cs-2f9a1c4e-7b3d-4a51-9e0c-2b6f1d8a4c33"}"#.to_string()
            } else {
                json!({ "errorId": 0, "status": "ready", "solution": { "cookies": cookies } }).to_string()
            };
            let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes());
        }
    });
    (url, asked)
}

/// A page with no widget on it is not the end of a solve: Cloudflare's interstitial is met with an `AntiCloudflareTask`
/// that names the node's own proxy and UA, and the cookie it earns is set on the browser for the site.
#[test]
fn a_page_with_no_widget_but_a_cloudflare_wall_is_met_with_the_solvers_cookie() {
    // The pins are the node's one global: the two wall tests take turns.
    let _turn = PINS.lock().unwrap_or_else(|e| e.into_inner());
    let (ws, heard) = wall_devtools();
    let (url, asked) = cookie_solver(json!([{ "name": "cf_clearance", "value": "the-pass" }, { "name": "__cf_bm", "value": "bm" }]));
    let mut pins = std::collections::BTreeMap::new();
    pins.insert("shop.example".to_string(), "http://lewis:secret@us.rapidproxy.io:5001".to_string());
    unbrowse_learn::proxy::pin_all(pins);
    let solved = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k")));
    unbrowse_learn::proxy::pin_all(Default::default());
    let line = solved.expect("the wall is met, not reported as no check");
    assert!(line.contains("Cloudflare's interstitial"), "{line}");
    assert!(line.contains("cf_clearance") && line.contains("__cf_bm"), "the cookies it kept are named: {line}");
    let task = asked.locked().clone().expect("a createTask was sent")["task"].clone();
    assert_eq!(task["type"], "AntiCloudflareTask");
    assert_eq!(task["websiteURL"], "https://shop.example/punish");
    assert_eq!(task["proxy"], "http:us.rapidproxy.io:5001:lewis:secret", "the pass belongs to the IP that solved it");
    assert!(task["userAgent"].as_str().unwrap_or_default().starts_with("Mozilla/5.0 "));
    let sent = heard.locked();
    let set: Vec<&Value> = sent.iter().filter(|(m, _)| m == "Network.setCookie").map(|(_, p)| p).collect();
    assert_eq!(set.len(), 2, "each cookie is set on the page's host");
    assert!(set.iter().any(|p| p["name"] == "cf_clearance" && p["value"] == "the-pass" && p["url"] == "https://shop.example/punish"), "{set:?}");
    assert!(sent.iter().any(|(m, _)| m == "Page.reload"), "the page is read again with the pass on it");
}

/// A wall no exit is set for is said plainly: its pass would belong to another IP than the walk's, and a gateway that
/// has none to hand over is the same as the owner having none.
#[test]
fn a_wall_with_no_exit_says_why_it_cannot_be_met() {
    let _turn = PINS.lock().unwrap_or_else(|e| e.into_inner());
    let (ws, _) = wall_devtools();
    let (url, _) = cookie_solver(json!([]));
    unbrowse_learn::proxy::pin_all(Default::default());
    crate::gateway::refuse("a test's refusal: no exit to hand over");
    let why = page_on(&ws).solve_with(Some(crate::solver::at(&url, "k"))).unwrap_err();
    crate::gateway::unrefuse();
    assert!(why.contains("Cloudflare's interstitial") && why.contains("no exit is set for shop.example"), "{why}");
}

/// A node with no pin of its own asks the gateway for its exit, and keeps it, so the walk leaves through the address the
/// solve did. The owner's own pin is never overridden by it.
#[test]
fn a_wall_takes_the_gateways_exit_when_the_owner_has_none_and_keeps_it() {
    let _turn = PINS.lock().unwrap_or_else(|e| e.into_inner());
    unbrowse_learn::proxy::pin_all(Default::default());
    let handed = exit_for("gw.example", || Some("http://u:p@exit.example:5001".into()));
    assert_eq!(handed.as_deref(), Some("http://u:p@exit.example:5001"));
    assert_eq!(unbrowse_learn::proxy::pinned("gw.example").as_deref(), Some("http://u:p@exit.example:5001"), "kept for the walk");
    unbrowse_learn::proxy::pin("own.example", "http://owner:p@own.example:5001");
    let kept = exit_for("own.example", || panic!("the gateway is asked only when the owner has none"));
    assert_eq!(kept.as_deref(), Some("http://owner:p@own.example:5001"), "the owner's own exit wins");
    unbrowse_learn::proxy::pin_all(Default::default());
    assert_eq!(exit_for("none.example", || None), None, "no exit anywhere is none");
}
