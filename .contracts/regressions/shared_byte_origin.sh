#!/bin/sh
# Shared bytes in an earlier response header, request header, or request body are an origin.
# The later call sends the live bytes, not the walked constant. One test, so a red names this property.
cd "$(dirname "$0")/../.." || exit 1
export CARGO_INCREMENTAL=0
exec "$(dirname "$0")/learn_test.sh" graph::tests::a_value_shared_with_an_earlier_request_is_taken_from_that_request
