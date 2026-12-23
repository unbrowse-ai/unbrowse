//! The required account step of setting up a new node (screens/onboarding.zig): sign up or log in with email in the
//! browser webpage (`link_start` with `mode: "signup"` or `"login"`). The node opens the page in the owner's browser
//! and waits on it; `link_status` says when the account is linked, and the node's `identity` event advances onboarding.
const nanoui = @import("nanoui");
const ui = nanoui.ui;
const look = @import("../look.zig");
const App = @import("../app.zig").App;
const wallet = @import("wallet.zig");

pub const title_said = "Sign in with your email";
pub const waiting_said = "Waiting for you to finish in your browser…";
pub const signup_said = "Sign up with email";
pub const login_said = "Log in";

/// The required account step of setting up (screens/onboarding.zig): Sign up or Log in via the browser webpage.
pub fn body(a: *App, c: *ui.Context) void {
    if (!a.sign_in_asked) {
        a.sign_in_asked = true;
        a.store.fetch(.link_status);
    }
    const l = a.store.get(.link_status);
    const waiting = if (l) |s| s.waiting else false;
    const busy = a.store.isBusy("link_start");
    {
        const words = ui.div(c).column().wFull().gap(8);
        defer words.end();
        look.title(c, title_said);
        look.body(c, "Enter your email in the page that opens in your browser to finish setting up Unbrowse. Your logins and keys stay on this computer.");
    }
    if (a.sign_in_page) |url| if (waiting) {
        const r = ui.div(c).row().wFull().gap(8).itemsCenter();
        defer r.end();
        if (!a.sign_in_opened) {
            look.mono(c, look.clipTo(c, url, 72), null);
            wallet.copyButton(a, c, "Copy", url, "Copied the sign-in page");
        } else {
            look.small(c, "Browser didn't open in front?");
            wallet.copyButton(a, c, "Copy link", url, "Copied the sign-in page");
        }
    };
    if (l) |s| if (s.@"error") |e| look.failText(c, e);
    if (a.err.len > 0) look.failText(c, a.err.get());
    {
        const r = ui.div(c).row().wFull().gap(10).itemsCenter();
        defer r.end();
        ui.key(c, "sign-in-signup");
        const signup_label = if (waiting and a.sign_in_mode == .signup) "Open sign-up again" else signup_said;
        if (look.primary(c, signup_label, .{ .size = .md, .loading = busy and a.sign_in_mode == .signup })) a.startSignIn(.signup);
        ui.key(c, "sign-in-login");
        const login_label = if (waiting and a.sign_in_mode == .login) "Open login again" else login_said;
        if (look.secondary(c, login_label, .{ .size = .md, .loading = busy and a.sign_in_mode == .login })) a.startSignIn(.login);
    }
    if (waiting) look.status(c, .running, waiting_said);
}
