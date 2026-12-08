//! The walks of the 4 Dec 2026 fresh-install benchmark that kept the wrong call or none, read again with no site asked.
//!
//! Each cut (`tests/fixtures/picks`) is a walk the node recorded on 5 Dec 2026, scrubbed: the page's own document and
//! the calls it sent, with no header but the content types and no cookie; lists cut short, scripts other than the
//! page's JSON state left out. The learn reads it through `corpus::picked_route`,
//! the live learn's own pick (`walk_pick`, `route_of`), so what these tests hold is what a cold `unbrowse do` keeps.
//!
//! - A flights ask on a flights page kept the hotels price strip beside the fare calendar (T21): `{"medianPrice": 13}`
//!   and no flight at all, `ok: true`.
//! - A hotels search kept the "Things to do" banner the results page carries (T22): theme-park tickets for a hotels ask.
//! - A package page and a news article answer in their own HTML, and both came back as needing clicks or typing (T16,
//!   T24): the version sat on the line under the package's name, and the article's byline and dateline sat in the
//!   article's own aside, which the page reader dropped as chrome.

use super::*;

/// A cut of a walk: the page, the goal, and the walk as the learner reads it.
struct Cut {
    url: String,
    goal: String,
    trace: Trace,
}

fn cut(name: &str) -> Cut {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/picks").join(name);
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("the cut")).expect("the cut is JSON");
    let said = |e: &serde_json::Value, k: &str| e[k].as_str().map(String::from);
    let exchanges = v["exchanges"]
        .as_array()
        .expect("the cut's exchanges")
        .iter()
        .map(|e| {
            let mime = said(e, "mime").unwrap_or_default();
            Exchange {
                method: said(e, "method").expect("a method"),
                url: url::Url::parse(e["url"].as_str().expect("an address")).expect("a captured address"),
                request_headers: said(e, "request_mime").map(|m| vec![("content-type".to_string(), m)]).unwrap_or_default(),
                request_body: said(e, "request_body"),
                status: e["status"].as_u64().expect("a status") as u16,
                response_headers: vec![("content-type".into(), mime.clone())],
                response_body: said(e, "response_body"),
                response_mime: mime,
                resource_type: said(e, "type"),
                main_frame: Some(true),
            }
        })
        .collect();
    Cut { url: said(&v, "url").expect("the page"), goal: said(&v, "goal").expect("the goal"), trace: Trace { exchanges, inputs: Vec::new() } }
}

/// What a cold learn keeps from the cut: the call as `METHOD host/path`, and who picked it; `Err` says why nothing.
fn picked(name: &str) -> Result<(String, &'static str), String> {
    let _offline = unbrowse_learn::http::offline();
    store::scratch_home("goal-subject-picks");
    let Cut { url, goal, trace } = cut(name);
    let p = super::corpus::picked_route(&url, &goal, trace, &[], None, None)?;
    let e = &p.trace.exchanges[p.index];
    Ok((format!("{} {}{}", e.method, e.url.host_str().unwrap_or_default(), e.url.path()), p.by))
}

/// T21, 4 Dec 2026 fresh-install benchmark: "find flight prices from Singapore to Bangkok" on a flights page kept
/// `/g/monthviewservice/…/hotels/indicativeprices/…` and answered hotel prices. The page loads the fare calendar and,
/// beside it, a strip of hotel prices for the same two cities. The site's own links name its sections (`/flights`,
/// `/hotels`, `/carhire`); a call that names a section the ask doesn't, while the ask names another, is about that
/// other thing.
///
/// The cut keeps the calls and the page, not the page's scripts: live, the fare calendar is tied to the ask through
/// the page's own code (the recording), and is the pick (re-run live 5 Dec 2026). Here no fare call is tied to it, so
/// the learn may keep nothing; it never keeps the strip.
#[test]
fn a_flights_ask_never_keeps_the_hotels_price_strip_beside_the_fares() {
    if let Ok((call, by)) = picked("flights-page-with-a-hotels-price-strip.json") {
        assert!(!call.contains("/hotels/"), "kept the hotels strip ({by}): {call}");
    }
}

/// T22, 4 Dec 2026 fresh-install benchmark: "search hotels in Paris for 2 adults with names, prices and links" kept
/// `secure.booking.com/xps/dist`, whose request asks for the results page's attractions banner, and answered with
/// "Things to do in Paris" (theme-park tickets, a river cruise). The page's own links name the attractions section;
/// the ask names hotels.
#[test]
fn a_hotels_ask_never_keeps_the_things_to_do_banner_beside_the_results() {
    let (call, by) = picked("hotels-search-with-a-things-to-do-banner.json").expect("the results are learned");
    assert!(!call.contains("/xps/"), "kept the attractions banner ({by}): {call}");
    assert_eq!(call, "GET www.booking.com/searchresults.html", "the results page ({by})");
}

/// T16, 4 Dec 2026 fresh-install benchmark: "latest published version of the react npm package" on the package's own
/// page came back `needs_hands`, "loading the page sends no call that answers the goal". The page is rendered on the
/// server and says `react`, then `19.3.1` on the next line; no call it makes holds the version.
#[test]
fn a_package_page_rendered_on_the_server_answers_its_version_from_its_own_html() {
    let (call, by) = picked("package-page-rendered-on-the-server.json").expect("the page itself answers, not needs_hands");
    assert_eq!(call, "GET www.npmjs.com/package/react", "the package's own page ({by})");
}

/// T24, 4 Dec 2026 fresh-install benchmark: "article headline, author, date and body text" on a news article came back
/// `needs_hands`. The article is in the page's own HTML; its byline and dateline sit in the article's own aside, which
/// the page reader dropped with the site's chrome, so the page was read as holding no date.
#[test]
fn an_article_page_rendered_on_the_server_answers_from_its_own_html_with_its_byline_and_date() {
    let (call, by) = picked("article-page-rendered-on-the-server.json").expect("the page itself answers, not needs_hands");
    assert_eq!(call, "GET www.theguardian.com/technology/2026/dec/04/openai-missing-revenue-targets-tech-sell-off", "the article itself ({by})");
    let Cut { url, trace, .. } = cut("article-page-rendered-on-the-server.json");
    let page = trace.exchanges.iter().find(|e| e.url.as_str() == url).expect("the article's document");
    let read = unbrowse_learn::page::read(page.response_body.as_deref().unwrap_or_default(), &page.url);
    let text = read["text"].as_str().unwrap_or_default();
    assert!(text.contains("Mark Sweney"), "the byline is read with the article");
    assert!(text.contains("4 Dec 2026"), "the dateline is read with the article");
    assert!(text.contains("OpenAI is missing its internal revenue targets"), "the article's body");
}

/// The scoring change itself, on the two cuts: the goal names one of the site's sections (`flight`, `hotel`), and a
/// call whose own address or request names another section and never the goal's is read as about that other thing.
/// The fare calendar, the results page and the results' own search call are not.
#[test]
fn a_call_naming_another_of_the_sites_sections_is_read_as_about_that_other_thing() {
    let about = |name: &str| {
        let Cut { url, goal, trace } = cut(name);
        let site = url::Url::parse(&url).expect("the page").host_str().expect("a host").to_string();
        let (asked, others) = goal_sections(&trace, &site, &goal, &[]);
        let elsewhere: Vec<String> = trace
            .exchanges
            .iter()
            .filter(|e| about_another_section(e, &asked, &others))
            .map(|e| format!("{} {}{}", e.method, e.url.host_str().unwrap_or_default(), e.url.path()))
            .collect();
        (asked, trace, elsewhere)
    };

    let (asked, trace, elsewhere) = about("flights-page-with-a-hotels-price-strip.json");
    assert!(asked.contains("flight"), "the ask names the flights section: {asked:?}");
    assert!(elsewhere.iter().any(|c| c.contains("/hotels/indicativeprices/")), "the hotels strip is about hotels: {elsewhere:?}");
    for e in &trace.exchanges {
        let path = e.url.path();
        if path.contains("/calendar/") || path.contains("/pricecalendar") || e.is_main_document() {
            assert!(!elsewhere.iter().any(|c| c.ends_with(path)), "{path} is about the flights asked: {elsewhere:?}");
        }
    }

    let (asked, _, elsewhere) = about("hotels-search-with-a-things-to-do-banner.json");
    assert!(asked.contains("hotel"), "the ask names the hotels section: {asked:?}");
    assert!(elsewhere.contains(&"POST secure.booking.com/xps/dist".to_string()), "the attractions banner is about attractions: {elsewhere:?}");
    assert!(!elsewhere.iter().any(|c| c.contains("searchresults") || c.contains("chunk-metadata")), "a call naming the results page is about it: {elsewhere:?}");
    let Cut { trace, .. } = cut("hotels-search-with-a-things-to-do-banner.json");
    let (asked, others) = goal_sections(&trace, "www.booking.com", "search hotels in Paris for 2 adults with names, prices and links", &["Paris".into()]);
    let full_search = trace.exchanges.iter().find(|e| e.request_body.as_deref().is_some_and(|b| b.contains("\"FullSearch\""))).expect("the results' own search call");
    assert!(!about_another_section(full_search, &asked, &others), "the results' own search call is about hotels");

    // Searching for a destination whose name matches another site section (e.g. city "Tours" on a site linking to /tours)
    // must never disqualify the fares API carrying ?destination=Tours.
    let make_ex = |url: &str, body: &str, doc: bool| Exchange {
        method: "GET".into(),
        url: url::Url::parse(url).expect("url"),
        request_headers: Vec::new(),
        request_body: None,
        status: 200,
        response_headers: vec![("content-type".into(), if doc { "text/html" } else { "application/json" }.into())],
        response_body: Some(body.into()),
        response_mime: if doc { "text/html" } else { "application/json" }.into(),
        resource_type: Some(if doc { "Document" } else { "Fetch" }.into()),
        main_frame: Some(doc),
    };
    let tours_page = make_ex("https://travel.example/search?destination=Tours", r#"<html><body><nav><a href="/flights">Flights</a><a href="/tours">Tours</a></nav></body></html>"#, true);
    let tours_api = make_ex("https://travel.example/api/fares?destination=Tours", r#"{"fares":[{"price":"$120"}]}"#, false);
    let tours_trace = Trace { exchanges: vec![tours_page, tours_api.clone()], inputs: Vec::new() };
    let (t_asked, t_others) = goal_sections(&tours_trace, "travel.example", "find flight prices", &["Tours".into()]);
    assert!(t_asked.contains("flight") && !t_others.contains("tour"), "destination query value must not become an unrelated section: {t_others:?}");
    assert!(!about_another_section(&tours_api, &t_asked, &t_others), "fares API for city Tours must not be disqualified");

    // An ordinary sort parameter (`?sort=popular` or `{"sort":"popular"}`) must not disqualify the fares API even when
    // the page also links to `/popular`, while an explicit `?vertical=hotels` selector still identifies another section.
    let pop_page = make_ex("https://travel.example/flights", r#"<html><body><nav><a href="/flights">Flights</a><a href="/popular">Popular</a><a href="/hotels">Hotels</a></nav></body></html>"#, true);
    let sort_api = make_ex("https://travel.example/api/fares?sort=popular", r#"{"fares":[{"price":"$120"}]}"#, false);
    let mut post_sort = make_ex("https://travel.example/api/fares", r#"{"fares":[{"price":"$120"}]}"#, false);
    post_sort.method = "POST".into();
    post_sort.request_body = Some(r#"{"sort":"popular"}"#.into());
    let vertical_hotels = make_ex("https://travel.example/api/search?vertical=hotels", r#"{"hotels":[{"price":"$99"}]}"#, false);
    let pop_trace = Trace { exchanges: vec![pop_page, sort_api.clone(), post_sort.clone(), vertical_hotels.clone()], inputs: Vec::new() };
    let (p_asked, p_others) = goal_sections(&pop_trace, "travel.example", "find flight prices", &[]);
    assert!(!about_another_section(&sort_api, &p_asked, &p_others), "sort=popular must not disqualify fares API");
    assert!(!about_another_section(&post_sort, &p_asked, &p_others), "JSON sort=popular must not disqualify fares API");
    assert!(about_another_section(&vertical_hotels, &p_asked, &p_others), "explicit vertical=hotels still names another section");
}

/// 5 Dec 2026 benchmark rerun (T06, UNB-384): a pre-JS search shell carrying one homepage link and a preload script
/// manifest must not be picked when a query-parameterised script feed in the same walk carries the actual search
/// results with titles and URLs.
#[test]
fn a_search_page_that_only_renders_an_empty_shell_picks_its_script_data_feed() {
    let _offline = unbrowse_learn::http::offline();
    store::scratch_home("ddg-script-feed-pick");
    let url = "https://search.example/?q=singapore+hawker+centre";
    let goal = "search results for singapore hawker centre with titles and links";
    let shell_html = r#"<!DOCTYPE html><html><head><title>singapore hawker centre at Search</title>
<script>window.__preloadData__={"ads":{"legacy":["/dist/wpl.auto-ads.js","/dist/wpl.map.js"]}};</script>
</head><body><a href="/">Search</a><div id="z"></div></body></html>"#;
    let feed_js = r#"window.execDeep = function() {App.pageLayout.load('d',[{"a":"Guide to Singapore hawker centres.","t":"Best Hawker Centres in Singapore","u":"https://guide.example/hawker-centres/"},{"a":"Maxwell Food Centre stalls.","t":"Maxwell Food Centre Singapore","u":"https://guide.example/maxwell/"},{"a":"Tiong Bahru Market hawker food.","t":"Tiong Bahru Market Guide","u":"https://guide.example/tiong-bahru/"},{"a":"Old Airport Road hawker stalls.","t":"Old Airport Road Food Centre","u":"https://guide.example/old-airport-road/"},{"a":"Chinatown Complex hawker centre.","t":"Chinatown Complex Market","u":"https://guide.example/chinatown-complex/"}]);};"#;
    let trace = Trace {
        exchanges: vec![
            Exchange {
                method: "GET".into(),
                url: url::Url::parse(url).unwrap(),
                request_headers: vec![],
                request_body: None,
                status: 200,
                response_headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                response_body: Some(shell_html.into()),
                response_mime: "text/html".into(),
                resource_type: Some("Document".into()),
                main_frame: Some(true),
            },
            Exchange {
                method: "GET".into(),
                url: url::Url::parse("https://links.search.example/d.js?q=singapore+hawker+centre&vqd=4-987654321").unwrap(),
                request_headers: vec![],
                request_body: None,
                status: 200,
                response_headers: vec![("content-type".into(), "application/x-javascript; charset=utf-8".into())],
                response_body: Some(feed_js.into()),
                response_mime: "application/x-javascript".into(),
                resource_type: Some("Script".into()),
                main_frame: Some(false),
            },
        ],
        inputs: vec![],
    };
    let p = super::corpus::picked_route(url, goal, trace, &[], None, None).expect("the script data feed must be picked");
    let e = &p.trace.exchanges[p.index];
    assert_eq!(e.url.path(), "/d.js", "must pick the results script feed, never the empty shell: {}", e.url);
}

/// 5 Dec 2026 benchmark rerun (T11, UNB-386): a server-rendered stays search page whose embedded `<script
/// type="application/json">` carries listings with names, prices, and record IDs (while detail anchors are constructed
/// client-side) must be picked rather than refused as needing clicks or typing.
#[test]
fn a_server_rendered_stays_page_with_embedded_names_prices_and_ids_is_kept_when_links_are_client_built() {
    let _offline = unbrowse_learn::http::offline();
    store::scratch_home("ssr-stays-embedded-state");
    let url = "https://www.stays.example/s/Osaka/homes";
    let landed_url = "https://www.stays.example.sg/s/Osaka/homes";
    let goal = "search stays in Osaka with listing names, prices and links";
    let listings: Vec<serde_json::Value> = (1..=6)
        .map(|i| {
            serde_json::json!({
                "__typename": "StaySearchResult",
                "title": format!("Flat in Chuo-ku Osaka #{i}"),
                "propertyId": format!("10000000{i}"),
                "demandStayListing": { "id": format!("RGVtYW5kU3RheUxpc3Rpbmc6MTAwMDAwMDAw{i}") },
                "structuredDisplayPrice": {
                    "primaryLine": {
                        "accessibilityLabel": format!("${}\u{00a0}SGD for 2 nights", 120 + i * 15),
                        "orderedComponents": [{ "discountedPrice": format!("${}\u{00a0}SGD", 120 + i * 15) }]
                    }
                },
                "contextualPictures": [{ "picture": format!("https://cdn.stays.example/img/{i}.jpg") }]
            })
        })
        .collect();
    let state = serde_json::json!({
        "niobeClientData": [[
            "StaysSearch:Osaka",
            { "data": { "presentation": { "staysSearch": { "results": { "searchResults": listings } } } } }
        ]]
    });
    let html = format!(
        r#"<!DOCTYPE html><html><head><title>Stays: Holiday Rentals &amp; Homes</title></head><body><div id="site-content">Homes Experiences Services Start your search Location Anywhere Check in Anytime Guests Add guests</div><script id="data-deferred-state-0" type="application/json">{state}</script></body></html>"#
    );
    let trace = Trace {
        exchanges: vec![
            Exchange {
                method: "GET".into(),
                url: url::Url::parse(url).unwrap(),
                request_headers: vec![],
                request_body: None,
                status: 302,
                response_headers: vec![("location".into(), landed_url.into())],
                response_body: Some(String::new()),
                response_mime: "text/html".into(),
                resource_type: Some("Document".into()),
                main_frame: Some(true),
            },
            Exchange {
                method: "GET".into(),
                url: url::Url::parse(landed_url).unwrap(),
                request_headers: vec![],
                request_body: None,
                status: 200,
                response_headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
                response_body: Some(html),
                response_mime: "text/html".into(),
                resource_type: Some("Document".into()),
                main_frame: Some(true),
            },
        ],
        inputs: vec![],
    };
    let p = super::corpus::picked_route(url, goal, trace, &[], None, None)
        .expect("server-rendered embedded stays with names, prices, and IDs must be picked, not refused");
    let e = &p.trace.exchanges[p.index];
    assert_eq!(e.url.as_str(), landed_url, "must pick the SSR stays document: {}", e.url);
}
