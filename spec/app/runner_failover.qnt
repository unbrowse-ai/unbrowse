// Formal state-machine model for two-way Boat <-> Steam Machine GitHub Actions runner routing and failover.
//
// Policy (`steam_small_boat_heavy`):
//   1. When both Steam Machine and Boat are healthy:
//      - `small` jobs run on Steam Machine (saves ~70-80% of Boat sandbox starts, keeping Boat under its
//        840 included starts/24h cap).
//      - `medium` and `large` jobs run on Boat (after `RECOVERY_HYSTERESIS` consecutive healthy Boat probes
//        when returning from a Boat outage/cap, preventing flapping right at a rolling-window boundary).
//   2. When Boat is capped/unavailable and Steam Machine is online:
//      - All three tiers (`small`, `medium`, `large`) fail over immediately to Steam Machine.
//   3. When Steam Machine is offline/asleep and Boat is healthy:
//      - All three tiers (`small`, `medium`, `large`) fail over immediately to Boat so PRs never hang.
//   4. When both are unavailable:
//      - Hold last targets without thrashing repository variables.
module runner_failover {
  type Target = str

  pure val STEAM: Target = "steam"
  pure val BOAT: Target = "boat"
  pure val VALID_TARGETS: Set[Target] = Set(STEAM, BOAT)
  pure val RECOVERY_HYSTERESIS: int = 2

  var boat_ok: bool
  var steam_ok: bool
  var boat_recovery_streak: int
  var small_target: Target
  var medium_target: Target
  var large_target: Target
  var initialized: bool
  var last_wrote: bool
  var write_count: int

  pure def nextStreak(b_ok: bool, s_ok: bool, cur_med: Target, cur_lrg: Target, streak: int): int =
    if (not(b_ok)) 0
    else if (not(s_ok)) RECOVERY_HYSTERESIS
    else if (cur_med == STEAM or cur_lrg == STEAM) (if (streak + 1 >= RECOVERY_HYSTERESIS) RECOVERY_HYSTERESIS else streak + 1)
    else RECOVERY_HYSTERESIS

  pure def desiredSmall(b_ok: bool, s_ok: bool, cur: Target): Target =
    if (s_ok) STEAM
    else if (b_ok) BOAT
    else cur

  pure def desiredHeavy(b_ok: bool, s_ok: bool, cur_med: Target, cur_lrg: Target, streak: int): Target =
    if (not(b_ok) and s_ok) STEAM
    else if (b_ok and not(s_ok)) BOAT
    else if (b_ok and s_ok) (
      if ((cur_med == STEAM or cur_lrg == STEAM) and (streak + 1 < RECOVERY_HYSTERESIS)) STEAM
      else BOAT
    )
    else cur_med

  action init = all {
    boat_ok' = true,
    steam_ok' = true,
    boat_recovery_streak' = RECOVERY_HYSTERESIS,
    small_target' = STEAM,
    medium_target' = BOAT,
    large_target' = BOAT,
    initialized' = true,
    last_wrote' = false,
    write_count' = 0,
  }

  action probe(next_boat_ok: bool, next_steam_ok: bool): bool = {
    val ns = nextStreak(next_boat_ok, next_steam_ok, medium_target, large_target, boat_recovery_streak)
    val d_small = desiredSmall(next_boat_ok, next_steam_ok, small_target)
    val d_med =
      if (not(next_boat_ok) and not(next_steam_ok)) medium_target
      else desiredHeavy(next_boat_ok, next_steam_ok, medium_target, large_target, boat_recovery_streak)
    val d_lrg =
      if (not(next_boat_ok) and not(next_steam_ok)) large_target
      else desiredHeavy(next_boat_ok, next_steam_ok, medium_target, large_target, boat_recovery_streak)
    val changed = (d_small != small_target) or (d_med != medium_target) or (d_lrg != large_target)
    all {
      boat_ok' = next_boat_ok,
      steam_ok' = next_steam_ok,
      boat_recovery_streak' = ns,
      small_target' = d_small,
      medium_target' = d_med,
      large_target' = d_lrg,
      initialized' = true,
      last_wrote' = changed,
      write_count' = if (changed) write_count + 1 else write_count,
    }
  }

  action step = any {
    probe(true, true),
    probe(false, true),
    probe(true, false),
    probe(false, false),
  }

  // Every tier is always either Steam Machine or Boat (never raw GitHub runners).
  val valid_targets_inv: bool =
    small_target.in(VALID_TARGETS) and medium_target.in(VALID_TARGETS) and large_target.in(VALID_TARGETS)

  // Immediate failover away from Boat whenever Boat is unavailable and Steam is online.
  val boat_down_uses_steam: bool =
    (not(boat_ok) and steam_ok) implies (
      small_target == STEAM and medium_target == STEAM and large_target == STEAM
    )

  // Immediate failover away from Steam whenever Steam is offline and Boat is healthy.
  val steam_down_uses_boat: bool =
    (boat_ok and not(steam_ok)) implies (
      small_target == BOAT and medium_target == BOAT and large_target == BOAT
    )

  // Fast small jobs always stay on Steam Machine whenever Steam Machine is online.
  val small_prefers_steam: bool =
    steam_ok implies (small_target == STEAM)

  // Once hysteresis is satisfied with both healthy, heavy tiers return to Boat.
  val recovered_heavy_on_boat: bool =
    (boat_ok and steam_ok and boat_recovery_streak == RECOVERY_HYSTERESIS) implies (
      medium_target == BOAT and large_target == BOAT
    )

  // Hysteresis streak stays within [0, RECOVERY_HYSTERESIS].
  val streak_bounded: bool =
    boat_recovery_streak >= 0 and boat_recovery_streak <= RECOVERY_HYSTERESIS

  // When both are unavailable, the controller never writes (holds steady).
  val both_down_no_write: bool =
    (not(boat_ok) and not(steam_ok)) implies not(last_wrote)

  val safety: bool = all {
    valid_targets_inv,
    boat_down_uses_steam,
    steam_down_uses_boat,
    small_prefers_steam,
    recovered_heavy_on_boat,
    streak_bounded,
    both_down_no_write,
  }
}
