#!/bin/sh
# A caller-composed page (path or query input, not a brace) whose id-like value a later non-goal call sends
# stays in the graph build() produces, and replay() with a changed caller value fetches the filled page and
# sends the live id without NeedsBrowser. A filter that matches nothing is not a pass (learn_test.sh).
set -u
here="$(CDPATH= cd "$(dirname "$0")" && pwd)"
exec sh "$here/learn_test.sh" graph::page_read_tests::a_caller_composed_page_a_later_call_reads_is_fetched_and_its_live_id_is_sent
