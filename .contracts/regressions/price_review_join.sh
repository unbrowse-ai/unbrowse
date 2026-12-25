#!/bin/sh
# A price call and a review call that share a record id come out of build() as one route,
# and the replayed answer carries the rating. This script runs that one test.
# A filter that matches nothing is not a pass (learn_test.sh).
set -u
here="$(CDPATH= cd "$(dirname "$0")" && pwd)"
exec sh "$here/learn_test.sh" graph::page_read_tests::a_price_and_a_review_that_share_a_record_id_are_one_route
