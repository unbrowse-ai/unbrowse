#!/bin/sh
# A place id the page's own function computes from the caller's value changes when that value changes.
# The call stays off the browser. One test, so a red names this property.
cd "$(dirname "$0")/../.." || exit 1
export CARGO_INCREMENTAL=0
exec "$(dirname "$0")/learn_test.sh" replay::signing_tests::a_place_id_computed_from_the_callers_value_changes_when_that_value_changes
