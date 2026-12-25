#!/usr/bin/env bash
# A wall the node can see is met with the configured solver wherever it is met: on a learn, on a page that shows a
# check (never only a named check page), and on a challenge page whose widget is drawn by its own script.
#
#   sh .contracts/regressions/solver_on_a_wall.sh            every surface
#   sh .contracts/regressions/solver_on_a_wall.sh learn      the learn asks the solver and keeps the pass
#   sh .contracts/regressions/solver_on_a_wall.sh person     a page that shows a check is solved where it is shown
#   sh .contracts/regressions/solver_on_a_wall.sh drawn      a challenge page's own render values reach the solver
#   sh .contracts/regressions/solver_on_a_wall.sh call       an own route asks the solver even under browser: never
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$ROOT/unbrowse-node"

learn() {
    # The learn: the solver is asked before the owner, and the pass it earns is kept in the site's jar.
    cargo test -p unbrowse-node-app --bins a_check_for_a_person_on_a_walk
    cargo test -p unbrowse-node-app --bins the_pages_a_solver_is_asked_about
    cargo test -p unbrowse-learn what_clears_a_door
}
person() {
    # The page that shows a check: solved where the markup names it, the node's browser where the script draws it.
    cargo test -p unbrowse-node-app --bins a_page_that_shows_a_check
}
drawn() {
    # The challenge page: its own render values reach the solver and the token goes to the widget's callback.
    cargo test -p unbrowse-node-app --bins a_check_drawn_by_the_pages_own_script
    # One reader still reads every reply, and the engine names no site.
    cargo test -p unbrowse-learn --test one_reader
    cargo test -p unbrowse-learn --test engine_is_general
}
call() {
    # A call on an own route registers the solver even when browser: never shuts the browser fallback.
    cargo test -p unbrowse-node-app --bins the_solver_is_asked_on_an_own_route_whether_or_not_the_ask_may_open_a_browser
}

case "${1:-all}" in
    learn) learn ;;
    person) person ;;
    drawn) drawn ;;
    call) call ;;
    all) learn; person; drawn; call ;;
    *) echo "usage: $0 [learn|person|drawn|call]" >&2; exit 2 ;;
esac

echo "SOLVER_ON_A_WALL_OK: ${1:-every surface} reaches the solver"
