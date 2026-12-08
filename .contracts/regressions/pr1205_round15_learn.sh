#!/usr/bin/env sh
set -eu
CARGO_TARGET_DIR=.contract-runs/learn-target CARGO_INCREMENTAL=0 cargo test \
  --manifest-path unbrowse-node/Cargo.toml \
  -p unbrowse-learn --lib -- \
  join_on_identity_does_not_recurse_into_nested_donor_objects_with_the_same_id \
  a_sighting_producer_runs_in_by_fields_even_when_the_old_page_marker_is_absent \
  steps_carrying_input_tracks_exact_forwarded_fields_not_whole_exchanges
