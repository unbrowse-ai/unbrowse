#!/bin/sh
# The route JSON from build() carries Field.description on a caller slot and omits it on a value the DAG sourced.
exec "$(dirname "$0")/learn_test.sh" graph::description_tests::a_caller_slot_round_trips_as_field_description_in_the_route_json
