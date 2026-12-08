//! The optional account step of setting up a new node (screens/onboarding.zig): sign up for a new Unbrowse account,
//! log in to an existing one, or skip for now. Both Sign up and Log in drive the website way of the node's one auth
//! flow (`link_start` with `mode: "signup"` or `"login"`): the node opens the page in the owner's browser and waits
//! on it; `link_status` says when the wallet is linked, and the node's `identity` event reads it again then.
//! Creating or linking an account is optional: Skip for now leaves the node working on its own wallet, and Settings
//! or Money links one later.
const nanoui = @import("nanoui");
const ui = nanoui.ui;
const look = @import("../look.zig");
const App = @import("../app.zig").App;
const wallet = @import("wallet.zig");

pub const title_said = "Sign up or log in";
pub const waiting_said = "Waiting for you to finish in your browser…";
pub const skip_said = "Skip for now";
pub const signup_said = "Sign up";
pub const login_said = "Log in";

/// The optional account step of setting up (screens/onboarding.zig): Sign up, Log in, or Skip for now.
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
        look.body(c, "Optional — your node already works on its own wallet. Sign up for a new Unbrowse account or log in to an existing one in your browser so what your node learns can earn under your account. You can always do this later in Settings.");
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
        ui.spacer(c);
        ui.key(c, "sign-in-skip");
        if (look.ghost(c, skip_said, .{ .size = .md })) a.skipSignIn();
    }
    if (waiting) look.status(c, .running, waiting_said);
}
