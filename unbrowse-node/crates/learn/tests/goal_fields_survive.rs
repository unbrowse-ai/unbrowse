//! A reply keeps the fields its goal names. 4 Dec 2026 fresh-install benchmark (UNB-373): seven of 22 `ok: true` first
//! answers came back with what the goal asked for left in `fields.more`. Each test is one recorded answer the benchmark
//! got from a real site (trimmed, no live call), read the way a call reads it (`paths`, `defaults_on`,
//! `shown_for_read`), and checks the values a person asked for are in `data`.

use serde_json::Value;
use unbrowse_learn::fields;

fn answer(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/answers/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(&path).expect("the recorded answer")).expect("JSON")
}

/// What a call hands back of `answer` for a route learned for `goal` on `page`, asked `asked`: its data and its fields.
fn reply(answer: &Value, goal: &str, page: &str, asked: &[&str]) -> (Value, fields::Shown) {
    let all = fields::paths(answer);
    let asked: Vec<String> = asked.iter().map(|a| a.to_string()).collect();
    let defaults = fields::defaults_on(&all, goal, &asked, page);
    let defaults = fields::page_defaults(answer, defaults, &asked);
    fields::shown_for_read(answer, all, &defaults, &[], goal)
}

fn list<'v>(v: &'v Value, pointer: &str) -> &'v Vec<Value> {
    v.pointer(pointer).and_then(Value::as_array).unwrap_or_else(|| panic!("no list at {pointer} in {v}"))
}

/// T04 (Uniqlo): every product came back as `"prices": {"guest": {"base": {"currency": {"symbol": "$"}}}}`, the sign
/// kept and the amount stripped.
#[test]
fn shop_search_prices_come_back_with_their_amounts_not_a_bare_currency_sign() {
    let a = answer("a-shop-search-with-prices-under-a-currency.json");
    let (data, shown) = reply(&a, "search Uniqlo Singapore jeans products with names and SGD prices", "https://www.uniqlo.com/sg/en/search?q=jeans", &["jeans"]);
    let items = list(&data, "/result/items");
    assert!(items.len() >= 3, "{data}");
    for item in items {
        assert!(item["name"].is_string(), "every product keeps its name: {item}");
        let amount = item.pointer("/prices/guest/base/value").and_then(Value::as_f64);
        assert!(amount.is_some_and(|n| n > 0.0), "every product keeps its price's amount, returned {:?}: {item}", shown.returned);
    }
    // A sign with its amount gone is a wrapper with its value cut out.
    assert!(!shown.returned.iter().any(|p| p.ends_with("currency.symbol")), "no currency sign stands in for a price: {:?}", shown.returned);
}

/// T05 (Google): `ok: true` with 47 bytes, `{"title": "rust async runtime - Google Search"}`: the results' links and their
/// words were left in `fields.more`.
#[test]
fn search_results_page_returns_its_result_links_and_titles_not_the_page_title_alone() {
    let a = answer("search-results-page-with-long-links.json");
    let (data, shown) = reply(&a, "search results for rust async runtime with titles and links", "https://www.google.com/search?q=rust+async+runtime", &["rust async runtime"]);
    let links = list(&data, "/links");
    assert!(links.len() >= 5, "the results come back, returned {:?}: {data}", shown.returned);
    for l in links.iter().take(5) {
        assert!(l["url"].as_str().is_some_and(|u| u.starts_with("https://")), "each result keeps its link: {l}");
        assert!(l["text"].as_str().is_some_and(|t| !t.is_empty()), "each result keeps its words: {l}");
    }
}

/// T19 (BBC Weather): the days' dates and their highs and lows (`localDate`, `maxTempC`, `minTempC`) were stripped, and
/// the forecast's issue time (the same on every day) came back as the dates.
#[test]
fn forecast_days_come_back_with_their_own_dates_highs_and_lows() {
    let a = answer("a-forecast-of-days-with-dates-highs-and-lows.json");
    let (data, shown) = reply(&a, "5-day weather forecast for London with dates, highs, lows and conditions", "https://www.bbc.com/weather/2643743", &["2643743"]);
    let days = list(&data, "/forecasts");
    assert!(days.len() >= 5, "{data}");
    let mut dates = Vec::new();
    for day in days {
        let report = &day["summary"]["report"];
        dates.push(report["localDate"].as_str().unwrap_or_else(|| panic!("each day keeps its date, returned {:?}: {day}", shown.returned)).to_string());
        assert!(report["maxTempC"].is_number(), "each day keeps its high: {day}");
        assert!(report["minTempC"].is_number(), "each day keeps its low: {day}");
    }
    dates.dedup();
    assert_eq!(dates.len(), days.len(), "each day's date is its own: {dates:?}");
}

/// T28 (MyCareersFuture): the goal asked for salaries and `results[].salary.minimum` was left in `fields.more`.
#[test]
fn job_postings_come_back_with_the_salaries_the_goal_asked_for() {
    let a = answer("job-postings-with-salaries.json");
    let (data, shown) = reply(&a, "list Data Analyst job postings in Singapore with job titles, companies and salaries", "https://www.mycareersfuture.gov.sg/search?search=Data%20Analyst&sortBy=relevancy&page=0", &["data analyst"]);
    let jobs = list(&data, "/results");
    assert!(jobs.len() >= 5, "{data}");
    for job in jobs {
        assert!(job["title"].is_string(), "{job}");
        assert!(job.pointer("/postedCompany/name").is_some_and(Value::is_string), "each posting keeps its company: {job}");
        assert!(job.pointer("/salary/minimum").is_some_and(Value::is_number), "each posting keeps its salary, returned {:?}: {job}", shown.returned);
    }
}

/// A reply whose defaults leave out a field the goal names says which, by path, so the agent can ask for it; a reply
/// that holds none of the goal's fields while the answer has them says it answers none of them.
#[test]
fn a_reply_that_leaves_out_what_the_goal_names_says_so() {
    let a = answer("job-postings-with-salaries.json");
    let goal = "list Data Analyst job postings in Singapore with job titles, companies and salaries";
    let all = fields::paths(&a);
    // Defaults chosen by an older rule: titles and scores, no salary.
    let stale = ["results[].title", "results[].title_match_score"].map(String::from);
    let (_, shown) = fields::shown_for_read(&a, all.clone(), &stale, &[], goal);
    assert!(shown.goal_left_out.iter().any(|p| p.starts_with("results[].salary")), "the salary left out is named: {:?}", shown.goal_left_out);
    assert!(shown.add.is_some_and(|a| a.contains("goal_left_out")), "{:?}", shown.add);
    assert!(!shown.answers_none_of_the_goal(), "titles are one of the goal's fields");
    let scores = ["results[].uuid", "results[].score"].map(String::from);
    let (_, shown) = fields::shown_for_read(&a, all, &scores, &[], goal);
    assert!(shown.answers_none_of_the_goal(), "an id and a score answer none of titles, companies or salaries: {:?}", shown.returned);
}
