#!/bin/sh
# A caller hole in the page address, in the path or the query, is fetched for its span.
# A fixed URL whose text contains a brace stays carried. Each test has to run.
# A filter that matches nothing is not a pass (learn_test.sh).
set -u
here="$(CDPATH= cd "$(dirname "$0")" && pwd)"
fail=0
sh "$here/learn_test.sh" replay::signing_tests::a_page_whose_address_is_the_callers_input_is_fetched_for_its_span || fail=1
sh "$here/learn_test.sh" replay::signing_tests::a_page_whose_query_is_the_callers_input_is_fetched_for_its_span || fail=1
sh "$here/learn_test.sh" replay::signing_tests::a_fixed_url_whose_text_contains_a_brace_is_still_carried || fail=1
exit "$fail"
