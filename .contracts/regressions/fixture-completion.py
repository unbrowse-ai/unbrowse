"""Keep the test clients waiting for completed fixture output, never early EOF."""
from pathlib import Path

client = Path("unbrowse-browser/cli/src/native/unbrowse/dashboard_cli.rs").read_text()
window = Path("unbrowse-sdk/typescript/test/cli-app.test.mjs").read_text()
launch = Path("unbrowse-node/crates/browser/src/cdp/lightpanda.rs").read_text()
exchange = client.split("fn exchange(", 1)[1].split("fn request_text", 1)[0]
assert "shutdown(" not in exchange, "a complete dashboard request must remain open for its reply"
assert 'readFileSync(said, "utf8").trim(), "unbrowse-window"' in window
assert 'mv "${said}.tmp" "${said}"' in window, "publish the window capture only after the line is complete"
assert 's.ends_with(\'\\n\')' in launch, "read both complete launch lines"
print("FIXTURE_COMPLETION_OK")
