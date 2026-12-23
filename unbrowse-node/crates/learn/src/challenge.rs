//! A page that asks for a person, as the agent's own eyes and hands: the node shows the page — a picture and what it
//! says — and the agent says what to do, one step at a time. The model is the agent's; nothing here calls one. The
//! page's own answer decides whether it passed, so a step never claims more than the page gave.

/// How long a hold presses when the agent names no time, and the longest it may: a pressed-and-held button fills in a
/// few seconds, and a hold is one step, its picture after it.
pub const HOLD: u64 = 10_000;
pub const HOLD_MOST: u64 = 20_000;

/// What the node may do to a page, as the agent asks it to.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// A click at a point, in CSS pixels of the picture.
    Click(f64, f64),
    /// A drag from one point to another: a slider, a puzzle piece.
    Drag((f64, f64), (f64, f64)),
    /// A press at a point, held for a while before it is let go: a button that asks to be pressed and held until it
    /// fills. A click lets go at once, so such a button never fills under one.
    Hold(f64, f64, u64),
    /// Type into whatever has the focus.
    Type(String),
    /// Press a key by name: `Enter`, `Tab`, `Escape`, `Backspace`.
    Press(String),
    /// Let the page work for a while.
    Wait(u64),
    /// The agent believes it is done: the page is read once more and says so, or doesn't.
    Done,
    /// The node meets the check itself: it reads the check's public key from the page, asks the captcha solver it has
    /// (the owner's, or Unbrowse's for a signed-in owner) for a token, and hands the token to the page as the check
    /// would. The page's own answer still decides whether it passed.
    Solve,
}

impl Act {
    /// The act an `action` name and its arguments describe, as the agent API takes them: `click` {x,y}, `drag`
    /// {x,y,to_x,to_y}, `hold` {x,y,ms}, `type` {text}, `press` {key}, `wait` {ms} or `done`.
    #[allow(clippy::too_many_arguments)]
    pub fn of(action: &str, x: Option<f64>, y: Option<f64>, to_x: Option<f64>, to_y: Option<f64>, text: Option<&str>, key: Option<&str>, ms: Option<u64>) -> Result<Self, String> {
        Ok(match action {
            "click" => Self::Click(x.ok_or("a click names x and y, in CSS pixels of the picture")?, y.ok_or("a click names x and y")?),
            "drag" => Self::Drag(
                (x.ok_or("a drag names x and y")?, y.ok_or("a drag names x and y")?),
                (to_x.ok_or("a drag names to_x and to_y")?, to_y.ok_or("a drag names to_x and to_y")?),
            ),
            "hold" => Self::Hold(x.ok_or("a hold names x and y, in CSS pixels of the picture")?, y.ok_or("a hold names x and y")?, ms.unwrap_or(HOLD).clamp(500, HOLD_MOST)),
            "type" => Self::Type(text.ok_or("a type names text")?.to_string()),
            "press" => Self::Press(key.ok_or("a press names key")?.to_string()),
            "wait" => Self::Wait(ms.unwrap_or(1000).min(20_000)),
            "done" => Self::Done,
            "solve" => Self::Solve,
            other => return Err(format!("the challenge takes look, click, drag, hold, type, press, wait, solve or done, not {other:?}")),
        })
    }

    /// What the step is, for the reply's `said`.
    /// The step as the browse command it amounts to (`click`, `type`…): what the rules an agent's commands cross read
    /// it as. `done` and `wait` only read the page, as a picture does.
    pub fn command(&self) -> &'static str {
        match self {
            // A solve answers the check, as a click on it does, and crosses the same gates.
            Act::Click(..) | Act::Hold(..) | Act::Solve => "click",
            Act::Drag(..) => "drag",
            Act::Type(_) => "type",
            Act::Press(_) => "press",
            Act::Wait(_) | Act::Done => "screenshot",
        }
    }

    pub fn said(&self) -> String {
        match self {
            Self::Click(x, y) => format!("clicked ({x:.0},{y:.0})"),
            Self::Drag((x, y), (tx, ty)) => format!("dragged ({x:.0},{y:.0}) to ({tx:.0},{ty:.0})"),
            Self::Hold(x, y, ms) => format!("held ({x:.0},{y:.0}) for {ms}ms"),
            Self::Type(t) => format!("typed {:?}", t.chars().take(60).collect::<String>()),
            Self::Press(k) => format!("pressed {k}"),
            Self::Wait(ms) => format!("waited {ms}ms"),
            Self::Done => "done".into(),
            Self::Solve => "solved with the captcha solver".into(),
        }
    }
}

/// What the node needs from a browser to show a page and take a step on it.
pub trait Page {
    /// The page as it is now, and the size it is laid out in, in CSS pixels.
    fn shot(&mut self) -> Result<Shot, String>;
    fn click(&mut self, x: f64, y: f64) -> Result<(), String>;
    fn drag(&mut self, from: (f64, f64), to: (f64, f64)) -> Result<(), String>;
    /// Presses at a point and lets go `ms` later.
    fn hold(&mut self, x: f64, y: f64, ms: u64) -> Result<(), String>;
    fn type_text(&mut self, text: &str) -> Result<(), String>;
    fn press(&mut self, key: &str) -> Result<(), String>;
    /// What the page is, and whether it still asks for a person.
    fn state(&mut self) -> Result<State, String>;
    fn settle(&mut self, ms: u64);
}

/// A picture of the page, and the viewport it was taken at.
#[derive(Clone, Debug)]
pub struct Shot {
    pub png: Vec<u8>,
    pub w: f64,
    pub h: f64,
}

/// What the page is, as every step reads it.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub url: String,
    pub title: String,
    /// The readable text of the page, cut by the driver to a few thousand characters.
    pub text: String,
    /// Whether the page still asks for an act a script cannot make.
    pub asks_a_person: bool,
}

/// The markup to decide a page from: the page as it came when it was sent whole, and its body when the reader's cap
/// cut the document before it. A fragment that ends inside the head carries none of the page — no links, no frames,
/// no words — and such a fragment is read as a document that is only a script and a check, so a page that had
/// already served the caller its results would be a door asking for a person.
pub fn page_or_body<'a>(html: &'a str, body: &'a str, cut: bool) -> &'a str {
    if cut && !body.trim().is_empty() { body } else { html }
}

/// Whether a page asks for a person: a document that is only a script and a check (`page::a_door`), or one that shows
/// a challenge widget — another site's frame on a page that is nothing else, the site's own frame at an address whose
/// path says what it is (`verify::challenge_response`), or a container carrying the widget's public key
/// (`data-sitekey`, the attribute every widget mounts on, whatever its frame does). A property of the page, not a
/// vendor's name.
/// Whether a page links to five or more other pages of its own site: a page of the site, not one that stands in
/// front of it.
fn links_around(doc: &scraper::Html, at: &url::Url) -> bool {
    scraper::Selector::parse("a[href]").is_ok_and(|a| {
        doc.select(&a)
            .filter_map(|l| l.value().attr("href"))
            .filter(|h| !h.starts_with('#'))
            .filter_map(|h| at.join(h).ok())
            .filter(|to| to.host_str().zip(at.host_str()).is_some_and(|(to, here)| crate::identity::same_site(to, here)) && to.path() != at.path())
            .map(|to| to.path().to_string())
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            >= 5
    })
}

/// Whether a page is a page of its site that carries a check's widget among its own content (a sign-up form with a
/// person check before its submit): it shows a widget (`shows_a_widget`), is no door (`page::a_door`), and asks for
/// something a person types or links around its own site. Such a page is the page asked for, with a check on it; a
/// page that is only the check stands in front of the page.
pub fn a_page_with_a_check(html: &str, at: &url::Url) -> bool {
    if crate::page::a_door(200, html, at) || !shows_a_widget(html, at) {
        return false;
    }
    let doc = scraper::Html::parse_document(html);
    let asks = scraper::Selector::parse("input:not([type=hidden]):not([type=checkbox]):not([type=radio]), textarea, select").is_ok_and(|s| doc.select(&s).next().is_some());
    asks || links_around(&doc, at)
}

pub fn asks_a_person(html: &str, at: &url::Url) -> bool {
    challenge_address(at) || crate::page::a_door(200, html, at) || shows_a_widget(html, at)
}

/// Whether an address is itself a challenge endpoint: a check screen whose path segment names a captcha or a
/// `__` challenge token, whatever its markup says. A challenge page can be an empty shell whose widget is wired by
/// script, or a redirect to a hosted check. The address itself says a person check is here, so an absent checkbox in
/// the DOM does not read the page as clear. The shape is generic: a whole segment that is or ends in `captcha` (not a
/// word inside a slug), or a `__` token naming a challenge. A host name alone and a bare `/challenge` page are not
/// enough: many ordinary sites live at names containing those words, or have a page by that name that asks nobody.
pub fn challenge_address(at: &url::Url) -> bool {
    let path = at.path().to_ascii_lowercase();
    path.split('/').any(|segment| {
        segment.ends_with("captcha") || (segment.starts_with("__") && segment.contains("challenge"))
    })
}

/// Whether a page shows a check's widget (the second half of `asks_a_person`): a container carrying the widget's
/// public key, the site's own frame at an address whose path says what it is, or another site's frame on a page that
/// is nothing else. A door that only waits on its own code shows none: it moves on by itself.
pub fn shows_a_widget(html: &str, at: &url::Url) -> bool {
    let doc = scraper::Html::parse_document(html);
    if scraper::Selector::parse("[data-sitekey]").is_ok_and(|s| doc.select(&s).next().is_some()) {
        return true;
    }
    // Another site's frame is a check's widget on a page that is nothing else. A page that links around its own
    // site is a page of the site, and the frames other sites fill on it are its adverts: read as widgets, every
    // page that carries an advert asked for a person, and a walk that had got through was given up.
    let links_around = links_around(&doc, at);
    let Ok(sel) = scraper::Selector::parse("iframe[src], frame[src]") else { return false };
    doc.select(&sel)
        .filter_map(|f| f.value().attr("src"))
        .filter_map(|src| at.join(src).ok())
        .any(|u| {
            let elsewhere = match (u.host_str(), at.host_str()) {
                (Some(to), Some(here)) => !crate::identity::same_site(to, here),
                _ => false,
            };
            // Another site's frame is a check's widget only on a page that is nothing else; the address of a frame
            // says what it is for the site's own frames, which is where the rule above reads an address. Another
            // site's frame on a page that links around its own site is the page's advert, and a walk that had got
            // through is not given up for it.
            (elsewhere && !links_around) || (!elsewhere && crate::verify::challenge_response(&u, &serde_json::json!({})))
        })
}

/// One control a page offers its reader, as the page's own snapshot names it: the role it plays, the words it shows,
/// whether a box is ticked, the handle the browser acts on it by, and whether it sits inside a frame another page
/// draws (a check's own widget) rather than in the page's own form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    pub role: String,
    pub name: String,
    pub checked: Option<bool>,
    pub handle: String,
    pub in_a_frame: bool,
}

/// The role a snapshot line gives a control, and the indent it sits at: a line is `- role "name" [attrs, ref=eN]`,
/// and its children are indented under it.
struct Line {
    indent: usize,
    role: String,
    name: String,
    attrs: String,
}

fn lines_of(snapshot: &str) -> Vec<Line> {
    snapshot
        .lines()
        .filter_map(|l| {
            let indent = l.len() - l.trim_start().len();
            let body = l.trim_start().strip_prefix('-')?.trim_start();
            let role_end = body.find(|c: char| c.is_whitespace() || c == '[' || c == '"').unwrap_or(body.len());
            let role = body[..role_end].to_string();
            if role.is_empty() {
                return None;
            }
            let name = match body[role_end..].trim_start().strip_prefix('"') {
                Some(rest) => rest.split('"').next().unwrap_or_default().to_string(),
                None => String::new(),
            };
            let attrs = match body.rfind('[') {
                Some(at) if body.ends_with(']') && at < body.len() - 1 => body[at + 1..body.len() - 1].to_string(),
                _ => String::new(),
            };
            Some(Line { indent, role, name, attrs })
        })
        .collect()
}

/// Whether a line is a frame another page is drawn in: the widget of a check is always one, and the page's own
/// content is not.
fn is_frame(role: &str) -> bool {
    role.eq_ignore_ascii_case("iframe") || role.eq_ignore_ascii_case("frame")
}

/// The handle a line's attributes name (`ref=e12`), if it names one.
fn handle_of(attrs: &str) -> Option<String> {
    attrs.split(',').map(str::trim).find_map(|a| a.strip_prefix("ref=")).filter(|r| !r.is_empty()).map(String::from)
}

/// Whether a line's attributes say its box is ticked: `checked=true`, or `checked=false`.
fn checked_of(attrs: &str) -> Option<bool> {
    attrs.split(',').map(str::trim).find_map(|a| a.strip_prefix("checked=")).and_then(|v| match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    })
}

/// The controls a page's snapshot names, in the order it shows them, each knowing whether a frame draws it.
pub fn controls_in(snapshot: &str) -> Vec<Control> {
    let mut frames: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    for line in lines_of(snapshot) {
        // A frame's children sit deeper than it: only frames above this line are its ancestors.
        frames.retain(|indent| *indent < line.indent);
        let Some(handle) = handle_of(&line.attrs) else {
            if is_frame(&line.role) {
                frames.push(line.indent);
            }
            continue;
        };
        let frame = is_frame(&line.role);
        out.push(Control {
            role: line.role,
            name: line.name,
            checked: checked_of(&line.attrs),
            handle,
            in_a_frame: !frames.is_empty(),
        });
        if frame {
            frames.push(line.indent);
        }
    }
    out
}

/// Whether an accessibility snapshot shows a person check: an unticked box a person ticks (a checkbox or a radio)
/// drawn inside a frame. A check's box is always drawn in its widget's frame, and a page's own box (a form's, a
/// newsletter's) is always in the page itself, so "a box inside a frame" tells them apart without naming a vendor.
///
/// The snapshot is the browser's own account of what a person reads, and the one view that pierces a closed shadow
/// root: a Turnstile or reCAPTCHA drawn there is in no light-DOM document (`document.querySelectorAll('iframe')` is
/// empty and the page's `outerHTML` is a bare shell), so the DOM read misses it while the box is plainly on screen. A
/// widget that has answered (its box ticked, or gone) asks no more.
pub fn snapshot_shows_a_check(snapshot: &str) -> bool {
    controls_in(snapshot)
        .iter()
        .any(|c| matches!(c.role.to_ascii_lowercase().as_str(), "checkbox" | "radio") && c.checked != Some(true) && c.in_a_frame)
}

/// The one act a page that asks for a person offers and only a person can make: a box nobody has ticked. A check's
/// box is inside the widget's frame; a page whose own form carries the only box offers that one. The page's own
/// reading of what it asks for is what makes a box the check's: this is asked only of a page that asks, and it takes
/// nothing from a page that doesn't.
pub fn the_check_offers(snapshot: &str) -> Option<Control> {
    let boxes: Vec<Control> = controls_in(snapshot)
        .into_iter()
        .filter(|c| c.role.eq_ignore_ascii_case("checkbox") && c.checked != Some(true))
        .collect();
    boxes.iter().find(|c| c.in_a_frame).cloned().or_else(|| match boxes.len() {
        1 => boxes.into_iter().next(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The agent's action names and their arguments, and the ones that name none.
    #[test]
    fn an_action_is_read_from_its_name_and_arguments() {
        assert_eq!(Act::of("click", Some(3.0), Some(4.0), None, None, None, None, None).unwrap(), Act::Click(3.0, 4.0));
        assert_eq!(
            Act::of("drag", Some(1.0), Some(2.0), Some(30.0), Some(40.0), None, None, None).unwrap(),
            Act::Drag((1.0, 2.0), (30.0, 40.0))
        );
        assert_eq!(Act::of("type", None, None, None, None, Some("hello"), None, None).unwrap(), Act::Type("hello".into()));
        assert_eq!(Act::of("press", None, None, None, None, None, Some("Enter"), None).unwrap(), Act::Press("Enter".into()));
        assert_eq!(Act::of("wait", None, None, None, None, None, None, Some(999_999)).unwrap(), Act::Wait(20_000));
        assert_eq!(Act::of("done", None, None, None, None, None, None, None).unwrap(), Act::Done);
        assert_eq!(Act::of("solve", None, None, None, None, None, None, None).unwrap(), Act::Solve);
        assert!(Act::of("click", Some(1.0), None, None, None, None, None, None).is_err());
        assert!(Act::of("teleport", None, None, None, None, None, None, None).is_err());
    }

    /// A button that asks to be pressed and held is met with a hold: a press at a point, let go only after the time
    /// named (ten seconds unsaid, within half a second and twenty), read as the click it amounts to.
    #[test]
    fn a_hold_presses_at_a_point_for_the_time_named() {
        assert_eq!(Act::of("hold", Some(664.0), Some(494.0), None, None, None, None, None).unwrap(), Act::Hold(664.0, 494.0, HOLD));
        assert_eq!(Act::of("hold", Some(1.0), Some(2.0), None, None, None, None, Some(6_000)).unwrap(), Act::Hold(1.0, 2.0, 6_000));
        assert_eq!(Act::of("hold", Some(1.0), Some(2.0), None, None, None, None, Some(999_999)).unwrap(), Act::Hold(1.0, 2.0, HOLD_MOST));
        assert_eq!(Act::of("hold", Some(1.0), Some(2.0), None, None, None, None, Some(1)).unwrap(), Act::Hold(1.0, 2.0, 500));
        assert!(Act::of("hold", Some(1.0), None, None, None, None, None, None).is_err(), "a hold names a point");
        let held = Act::Hold(664.0, 494.0, 8_000);
        assert_eq!((held.command(), held.said().as_str()), ("click", "held (664,494) for 8000ms"));
    }

    /// A page that is only a script and a check asks for a person; so does one that frames another site; a page with a
    /// form and links does not.
    /// Each step reads as the browse command it amounts to, which the rules an agent's commands cross are written
    /// for, and says what it did in a line: waiting and saying done only look at the page, as a picture does.
    #[test]
    fn each_step_is_the_command_it_amounts_to_and_says_what_it_did() {
        let long = "x".repeat(80);
        let steps = [
            (Act::Click(12.4, 33.6), "click", "clicked (12,34)".to_string()),
            (Act::Drag((1.0, 2.0), (310.2, 2.0)), "drag", "dragged (1,2) to (310,2)".to_string()),
            (Act::Type(long.clone()), "type", format!("typed {:?}", &long[..60])),
            (Act::Press("Enter".into()), "press", "pressed Enter".to_string()),
            (Act::Wait(500), "screenshot", "waited 500ms".to_string()),
            (Act::Done, "screenshot", "done".to_string()),
            (Act::Solve, "click", "solved with the captcha solver".to_string()),
        ];
        for (act, command, said) in steps {
            assert_eq!((act.command(), act.said()), (command, said), "{act:?}");
        }
    }

    /// A page of the site with a check's widget among its own content (a sign-up form with a person check before its
    /// submit) is the page asked for, with a check on it: it asks for something typed, or links around its own site.
    /// A widget alone, or a form with no widget, is not such a page.
    #[test]
    fn a_form_with_a_check_on_it_is_the_page_asked_for() {
        let at = url::Url::parse("https://site.example/signup").unwrap();
        let widget = "<div class=\"cf-turnstile\" data-sitekey=\"1x000\"></div>";
        let form = format!("<html><body><h1>Create your account</h1><form><input type=email name=email><input type=password name=pw>{widget}<button>Sign up</button></form></body></html>");
        assert!(a_page_with_a_check(&form, &at));
        let links: String = (0..8).map(|n| format!("<a href=\"/topic/{n}\">Topic {n}</a>")).collect();
        assert!(a_page_with_a_check(&format!("<html><body><nav>{links}</nav><p>Vote below</p>{widget}</body></html>"), &at), "a page that links around its site");
        assert!(!a_page_with_a_check(&format!("<html><body>{widget}</body></html>"), &at), "the widget alone stands in front of the page");
        assert!(!a_page_with_a_check("<html><body><form><input type=email name=email><button>Go</button></form></body></html>", &at), "no widget, no check");
        let hidden = format!("<html><body><form><input type=hidden name=t value=1><input type=checkbox name=c>{widget}</form></body></html>");
        assert!(!a_page_with_a_check(&hidden, &at), "a hidden field or a box is nothing a person types");
    }

    #[test]
    fn a_page_that_asks_for_a_person_is_read_from_the_page() {
        let at = url::Url::parse("https://site.example/").unwrap();
        assert!(asks_a_person("<html><head><title>One moment</title><script src=/c.js></script></head><body>Checking</body></html>", &at));
        assert!(asks_a_person("<html><body><iframe src=\"https://widget.example/frame\"></iframe></body></html>", &at));
        // A widget the site serves itself still asks when its own address says what it is, and so does one whose frame
        // lives out of reach (a closed shadow root): its container carries the widget's public key.
        assert!(asks_a_person("<html><body><iframe src=\"/recaptcha/api2/anchor\"></iframe></body></html>", &at));
        assert!(asks_a_person("<html><body><div class=\"cf-turnstile\" data-sitekey=\"1x000\"></div></body></html>", &at));
        assert!(!asks_a_person("<html><body><iframe src=\"/embed/player\"></iframe><p>Welcome</p></body></html>", &at));
        // A page of the site with an advert in another site's frame asks nobody: it links around its own site.
        let links: String = (0..8).map(|n| format!("<a href=\"/topic/{n}\">Topic {n}</a>")).collect();
        assert!(!asks_a_person(&format!("<html><body><nav>{links}</nav><h1>Results</h1><iframe src=\"https://ads.example/slot\"></iframe></body></html>"), &at));
        assert!(!asks_a_person(
            "<html><body><form><input name=q></form><a href=/about>About</a><p>Welcome to the site</p></body></html>",
            &at
        ));
    }

    /// A challenge redirect whose DOM is only a logo or an empty shell still asks: its address names a check endpoint.
    /// Ordinary hosts and ordinary paths that merely contain a check word do not ask a person for their every page.
    #[test]
    fn a_challenge_address_asks_a_person_even_when_the_dom_is_an_empty_shell() {
        let at = |u: &str| url::Url::parse(u).unwrap();
        let instagram = at("https://www.instagram.com/auth_platform/recaptcha/?apc=abc");
        assert!(challenge_address(&instagram));
        assert!(asks_a_person("<html><body><img alt=\"Meta\"></body></html>", &instagram));
        assert!(!asks_a_person("<html><body><img alt=\"Meta\"></body></html>", &at("https://www.instagram.com/accounts/login/")));
        assert!(challenge_address(&at("https://www.google.com/recaptcha/api2/anchor?k=x")));
        assert!(challenge_address(&at("https://geo.captcha-delivery.com/captcha/?t=fe")));
        assert!(challenge_address(&at("https://example.com/check/__challenge_token")));
        assert!(!challenge_address(&at("https://example.com/blog/how-recaptcha-works")));
        assert!(!challenge_address(&at("https://example.com/products")));
        assert!(!challenge_address(&at("https://example.com/blog/challenge-coin")));
        assert!(!challenge_address(&at("https://example.com/challenge")), "a bare challenge page is not a check endpoint");
        assert!(!challenge_address(&at("https://example.com/challenges/30-day")), "a challenge slug is not a check endpoint");
        assert!(!challenge_address(&at("https://example.com/cdn-cgi/l/email-protection")), "an ordinary infrastructure path is not a check endpoint");
        assert!(!challenge_address(&at("https://challenger.example/")), "a host whose name contains a check word is not a check endpoint");
        assert!(!challenge_address(&at("https://captchaland.example/products")), "a host whose name contains a check word is not a check endpoint");
        assert!(!asks_a_person("<html><body><h1>Products</h1></body></html>", &at("https://captchaland.example/products")));
    }

    /// The walk that exposed it: a search page that links around its own site, has already served the caller its
    /// results, and carries another site's frame whose address says captcha (the widget's own bootstrap, mounted on a
    /// page that never gates on it) was read as a page asking for a person. The door then rested, the walk was given
    /// up and the agent was sent to solve a check that was not there. The site's own frame still asks wherever it
    /// sits, and another site's frame on a page that is nothing else still asks.
    #[test]
    fn another_sites_frame_on_a_page_of_the_site_is_not_a_check() {
        let at = url::Url::parse("https://www.example.com/search?query=volcano").unwrap();
        let links: String = (0..8).map(|n| format!("<a href=\"/topic/{n}\">Topic {n}</a>")).collect();
        let widget = "https://widget.example/recaptcha/api2/aframe";
        assert!(
            !asks_a_person(&format!("<html><body><nav>{links}</nav><h1>Results</h1><iframe src=\"{widget}\"></iframe></body></html>"), &at),
            "a page of its own site with another site's frame is a page, not a check"
        );
        assert!(
            asks_a_person(&format!("<html><body><iframe src=\"{widget}\"></iframe></body></html>"), &at),
            "another site's frame on a page that is nothing else still asks"
        );
        assert!(
            asks_a_person(&format!("<html><body><nav>{links}</nav><iframe src=\"/recaptcha/api2/aframe\"></iframe></body></html>"), &at),
            "the site's own frame says what it is by its address, wherever it sits"
        );
    }

    /// The walk that exposed it: a page of 876 KB whose head ran to 810 KB was sent to the reader as the first 300 KB
    /// of that head — no `<body>`, no link, no frame, no word — and `a_door` read the script-only fragment as a
    /// check, so a page that had already served the caller its results asked for a person. When the cap cut the
    /// document only the body may be decided on; and that body, which links around its own site and carries another
    /// site's frame as an advert, is a page and not a check.
    #[test]
    fn a_document_cut_before_its_body_is_decided_from_its_body() {
        let at = url::Url::parse("https://www.example.com/search?query=volcano").unwrap();
        let head = "<html><head><script src=/app.js></script><style>.a{color:red}</style></head>";
        let links: String = (0..8).map(|n| format!("<a href=\"/topic/{n}\">Topic {n}</a>")).collect();
        let body = format!("<body><nav>{links}</nav><h1>Results</h1><iframe src=\"https://widget.example/recaptcha/api2/aframe\"></iframe></body></html>");
        assert!(asks_a_person(head, &at), "the head's own fragment is only a script and a check: sent alone it reads as a door");
        assert_eq!(page_or_body(head, &body, true), body.as_str(), "cut at the head, the body is what is decided on");
        assert!(!asks_a_person(page_or_body(head, &body, true), &at), "the body links around its own site: a page, not a check");
        assert_eq!(page_or_body(head, "", true), head, "with no body sent, the fragment is what there is");
        let whole = "<html><head><title>Search</title></head><body><h1>Results</h1></body></html>";
        assert_eq!(page_or_body(whole, "", false), whole, "sent whole, the page is not replaced by anything");
    }
    /// The walk that exposed it: t-online.de's check is a frame the widget draws, and the box inside it is the one act
    /// the page offers that only a person makes. The snapshot names it, so the node ticks it without a model, a
    /// picture or a round trip, which is the whole of a short timer.
    #[test]
    fn the_box_a_checks_frame_draws_is_the_act_a_page_that_asks_offers() {
        let snapshot = "- document\n  - heading \"Suche\" [ref=e1]\n  - Iframe \"reCAPTCHA\" [ref=e15, url=https://widget.example/anchor]\n    - checkbox \"I'm not a robot\" [checked=false, ref=e17]\n    - link \"reCAPTCHA\" [ref=e16, url=https://widget.example/]\n  - button \"zur Suche\" [ref=e13]\n";
        assert_eq!(the_check_offers(snapshot), Some(Control { role: "checkbox".into(), name: "I'm not a robot".into(), checked: Some(false), handle: "e17".into(), in_a_frame: true }));
    }

    /// The page's own box is no check: a page that asks offers a box inside the widget's frame, and a page whose only
    /// box is its own form's offers that one only when it is the only box there is. A page with several own boxes,
    /// none of them the check's, offers nothing for the node to take.
    #[test]
    fn a_pages_own_boxes_are_not_the_check_unless_one_is_all_it_has() {
        let own = "- document\n  - checkbox \"Newsletter\" [checked=false, ref=e4]\n  - checkbox \"Terms\" [checked=false, ref=e5]\n";
        assert_eq!(the_check_offers(own), None, "a page's own boxes are nobody's check");
        let one = "- document\n  - checkbox \"I am a person\" [checked=false, ref=e5]\n  - button \"Continue\" [ref=e6]\n";
        assert_eq!(the_check_offers(one).map(|c| c.handle), Some("e5".into()));
        let ticked = "- document\n  - Iframe \"check\" [ref=e1]\n    - checkbox \"I'm not a robot\" [checked=true, ref=e2]\n";
        assert_eq!(the_check_offers(ticked), None, "a box already ticked is no act left to make");
        assert_eq!(the_check_offers("- document\n  - heading \"Nothing here\" [ref=e1]\n"), None);
        assert_eq!(the_check_offers(""), None);
    }

    /// A frame's children are its own, and a control after it is the page's again: the box a later frame draws is the
    /// second frame's.
    #[test]
    fn a_frame_is_its_childrens_and_the_page_after_it() {
        let snapshot = "- document\n  - Iframe \"first\" [ref=e1]\n    - checkbox \"a\" [checked=false, ref=e2]\n  - checkbox \"b\" [checked=false, ref=e3]\n  - Iframe \"second\" [ref=e4]\n    - checkbox \"c\" [checked=false, ref=e5]\n";
        let all = controls_in(snapshot);
        let got: Vec<(&str, bool)> = all.iter().map(|c| (c.name.as_str(), c.in_a_frame)).collect();
        assert_eq!(got, vec![("first", false), ("a", true), ("b", false), ("second", false), ("c", true)]);
        assert_eq!(the_check_offers(snapshot).map(|c| c.handle), Some("e2".into()), "the frame's box is the first taken");
    }

    /// The accessibility snapshot is the one view that pierces a closed shadow root: a Turnstile's iframe and its
    /// "Verify you are human" box are in no light-DOM document (`document.querySelectorAll('iframe')` is empty and the
    /// page's `outerHTML` is a bare shell), so `asks_a_person` read from the DOM says the page asks nobody while the
    /// box is plainly on screen. The snapshot names the widget as a frame carrying a challenge, and the box inside it.
    /// This was nopecha's Turnstile demo (2026-12-09) and Instagram's reCAPTCHA: the challenge tool said "no check
    /// here" and the owner clicked by hand. The same generic words for every site, never a vendor's name.
    #[test]
    fn a_widget_in_a_closed_shadow_root_asks_for_a_person_as_the_snapshot_shows_it() {
        // What `snapshot -i` gives: a frame line, its box indented under it, refs as the browser names them.
        let turnstile = "- generic\n  - StaticText \"Cloudflare Turnstile\"\n  - link \"More info\" [ref=e7]\n  - Iframe \"Widget containing a Cloudflare security challenge\" [ref=e8]\n    - generic\n      - alert\n        - LabelText\n          - checkbox \"Verify you are human\" [checked=false, ref=e12]\n";
        assert!(snapshot_shows_a_check(turnstile), "a challenge frame with an unticked box asks");

        // A reCAPTCHA drawn in a cross-site frame, read the same way.
        let recaptcha = "- document\n  - heading \"Sign in\" [ref=e1]\n  - Iframe \"reCAPTCHA\" [ref=e2]\n    - checkbox \"I'm not a robot\" [checked=false, ref=e3]\n";
        assert!(snapshot_shows_a_check(recaptcha), "a reCAPTCHA's frame and box ask");

        // A box drawn in ANY frame asks, even one whose name doesn't say "challenge" (Cloudflare names its frame
        // "Widget containing a Cloudflare security challenge"; another vendor's frame may be named for a company).
        let unnamed_frame = "- document\n  - Iframe \"Widget\" [ref=e1]\n    - checkbox \"\" [checked=false, ref=e2]\n";
        assert!(snapshot_shows_a_check(unnamed_frame), "a box inside a frame is a check's box");

        // The site's own box in no frame (a newsletter) is not a check.
        let own_box = "- document\n  - heading \"Newsletter\" [ref=e1]\n  - checkbox \"Subscribe\" [checked=false, ref=e2]\n";
        assert!(!snapshot_shows_a_check(own_box), "a page's own box is not a challenge");

        // A frame with no box (a video, a map) asks nobody.
        let plain_frames = "- document\n  - Iframe \"Video player\" [ref=e1]\n    - button \"Play\" [ref=e2]\n";
        assert!(!snapshot_shows_a_check(plain_frames), "a frame with no box asks nobody");

        // A box already ticked is the site saying it no longer asks.
        let ticked = "- document\n  - Iframe \"Widget containing a Cloudflare security challenge\" [ref=e1]\n    - checkbox \"Verify you are human\" [checked=true, ref=e2]\n";
        assert!(!snapshot_shows_a_check(ticked), "a box already ticked asks no more");

        assert!(!snapshot_shows_a_check(""));
        assert!(!snapshot_shows_a_check("- document\n  - heading \"Nothing here\" [ref=e1]\n"));
    }
}
