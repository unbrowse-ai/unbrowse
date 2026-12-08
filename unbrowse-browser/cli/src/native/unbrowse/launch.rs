//! Unbrowse fork: switches the browser starts with, whatever the node asked for.
//!
//! FedCM is off. With it on, a site's "Sign in with Google" button asks Chrome itself for the sign-in window, and
//! Chrome opens it with no opener (seen on eatigo.com, Chrome 158): no session can tell that window is its own, so the
//! agent's click looks like it did nothing and the sign-in stays out of its reach. With FedCM off, Google's script
//! opens the window from its button, which names an opener a session follows (`tab.rs`), as it does in a browser
//! without FedCM. Chrome reads one `--disable-blink-features` switch, so the node's own (`AutomationControlled`) and
//! any other are merged into one.

const BLINK_FEATURES_OFF: &[&str] = &["FedCm"];

/// The launch's extra switches, with every `--disable-blink-features` merged into one that also turns
/// `BLINK_FEATURES_OFF` off, where the others were.
pub fn args(given: &[String]) -> Vec<String> {
    const SWITCH: &str = "--disable-blink-features=";
    let mut off: Vec<String> = Vec::new();
    let mut at: Option<usize> = None;
    let mut args: Vec<String> = Vec::new();
    for arg in given {
        match arg.strip_prefix(SWITCH) {
            Some(values) => {
                at.get_or_insert(args.len());
                for feature in values.split(',').map(str::trim).filter(|f| !f.is_empty()) {
                    if !off.iter().any(|f| f == feature) {
                        off.push(feature.to_string());
                    }
                }
            }
            None => args.push(arg.clone()),
        }
    }
    for feature in BLINK_FEATURES_OFF {
        if !off.iter().any(|f| f == feature) {
            off.push(feature.to_string());
        }
    }
    args.insert(at.unwrap_or(args.len()), format!("{SWITCH}{}", off.join(",")));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blink_switches(args: &[String]) -> Vec<&str> {
        args.iter().filter_map(|a| a.strip_prefix("--disable-blink-features=")).collect()
    }

    /// A launch nobody gave switches to has FedCM off.
    #[test]
    fn fedcm_is_off_by_default() {
        assert_eq!(args(&[]), vec!["--disable-blink-features=FedCm".to_string()]);
    }

    /// The node's own switch and FedCM's are one switch, which Chrome reads whole; the rest stay as given, in order.
    #[test]
    fn the_nodes_blink_switch_and_fedcms_are_one() {
        let given: Vec<String> = ["--disable-blink-features=AutomationControlled", "--proxy-server=socks5://127.0.0.1:1", "--disable-blink-features=Foo,FedCm"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let out = args(&given);
        assert_eq!(blink_switches(&out), vec!["AutomationControlled,Foo,FedCm"], "{out:?}");
        assert_eq!(out, vec!["--disable-blink-features=AutomationControlled,Foo,FedCm".to_string(), "--proxy-server=socks5://127.0.0.1:1".to_string()]);
    }
}
