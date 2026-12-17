//! Opt-in daily USDC budget for route listings and free `$0` listing (`decide.listing-budget-opt-in`).
//!
//! - By default `Settings::listing_budget_usdc_per_day` is `None` (unlimited): the node can list as many routes as
//!   qualify and launch their coins with `coin.dev-buy`.
//! - When the owner opts in to a daily USDC budget (`Some(usdc)`, including `Some(0.0)`), total USDC spent on route
//!   listings in a UTC day (coin launch `coin.dev-buy` + listing gas) is bounded by that budget and persisted in
//!   `<chain>/listing-spend.json` (`unbrowse_files::LISTING_SPEND`).
//! - Money is never required to list (R2.15): when a wallet has `$0` (no spendable balance or gas) or once the opt-in
//!   daily listing budget is spent, eager `Listings.show` and `coin.dev-buy` are skipped cleanly so routes still list
//!   for free and earn USDC directly through `Listings.showAndClaim` (R2.18).
//! - Matches `spec/app/coin_auto_stake.qnt` (`plan_listing_dev_buy`).

use std::path::{Path, PathBuf};

use alloy::primitives::U256;
use serde::{Deserialize, Serialize};
use unbrowse_core::KeyStore;

use crate::chain::coins::{cap_auto_stake, plan_auto_stake, AutoStakeInputs, AutoStakePlan};
use crate::{chain, rpc, store};

/// Exact micro-USDC units per whole USDC (`0.000001 USDC`, R0.6).
pub const MICROS_PER_USDC: u64 = 1_000_000;

/// Native gas wei per micro-USDC on Arc (18-decimal native USDC gas / 1e6 = 1e12 wei per micro-USDC).
const WEI_PER_MICRO: u64 = 1_000_000_000_000;

/// Marker phrase identifying errors where a listing write stopped itself for the opt-in daily listing budget.
const FOR_LISTING_BUDGET: &str = "daily route-listing budget";

/// Total USDC spent on route listings on UTC `day` (`now / 86_400`), in exact micro-USDC (`1_000_000` = `$1.00`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListingSpend {
    pub day: u64,
    pub spent_micros: u64,
}

impl ListingSpend {
    fn on(self, day: u64) -> Self {
        if self.day == day { self } else { Self { day, spent_micros: 0 } }
    }
}

static LEDGER: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub fn spend_path() -> PathBuf {
    chain::dir().join("listing-spend.json")
}

pub fn today_day() -> u64 {
    store::now() / 86_400
}

/// Converts a budget ceiling in USDC to micro-USDC (flooring so we never overshoot the owner's cap).
pub fn budget_to_micros(usdc: f64) -> u64 {
    if !(usdc.is_finite() && usdc > 0.0) {
        return 0;
    }
    let scaled = (usdc * MICROS_PER_USDC as f64).floor();
    if scaled >= u64::MAX as f64 { u64::MAX } else { scaled as u64 }
}

/// Converts a USDC cost to micro-USDC (rounding up so charges never undercount).
pub fn cost_to_micros(usdc: f64) -> u64 {
    if !(usdc.is_finite() && usdc > 0.0) {
        return 0;
    }
    let scaled = (usdc * MICROS_PER_USDC as f64).ceil();
    if scaled >= u64::MAX as f64 { u64::MAX } else { scaled as u64 }
}

pub fn micros_to_usdc(micros: u64) -> f64 {
    micros as f64 / MICROS_PER_USDC as f64
}

/// Converts native 18-decimal Arc gas wei to micro-USDC, rounding up so gas charges never undercount.
pub fn gas_wei_to_micros(wei: U256) -> u64 {
    if wei.is_zero() {
        return 0;
    }
    let step = U256::from(WEI_PER_MICRO);
    let micros = wei.saturating_add(step - U256::from(1u64)) / step;
    micros.try_into().unwrap_or(u64::MAX)
}

/// Converts micro-USDC to native 18-decimal Arc gas wei.
pub fn micros_to_gas_wei(micros: u64) -> U256 {
    U256::from(micros).saturating_mul(U256::from(WEI_PER_MICRO))
}

/// Converts UNB token units to micro-USDC using `unb_per_usdc` (`steadyQuoteUnbOut(1 USDC)`), rounding up.
/// Returns `None` when `unb_units > 0` and the pool cannot price UNB (`unb_per_usdc == 0`).
pub fn unb_to_usdc_micros_ceil(unb_units: U256, unb_per_usdc: U256) -> Option<u64> {
    if unb_units.is_zero() {
        return Some(0);
    }
    if unb_per_usdc.is_zero() {
        return None;
    }
    let num = unb_units.saturating_mul(U256::from(MICROS_PER_USDC)).saturating_add(unb_per_usdc - U256::from(1u64));
    let micros = num / unb_per_usdc;
    Some(micros.try_into().unwrap_or(u64::MAX))
}

/// Remaining daily listing budget in micro-USDC (`None` when the owner did not opt in to a daily budget).
pub fn remaining_micros(budget: Option<f64>, spent_micros: u64) -> Option<u64> {
    budget.map(|b| budget_to_micros(b).saturating_sub(spent_micros))
}

/// Whether `min_cost_micros` of upfront listing spend is permitted under `budget` given `spent_micros`.
pub fn allows_upfront_spend(budget: Option<f64>, spent_micros: u64, min_cost_micros: u64) -> bool {
    match remaining_micros(budget, spent_micros) {
        None => true,
        Some(rem) => rem > 0 && rem >= min_cost_micros,
    }
}

/// Whether `error` indicates a listing write was skipped/stopped because the opt-in daily listing budget was reached.
pub fn stopped_for_budget(error: &str) -> bool {
    error.contains(FOR_LISTING_BUDGET)
}

fn budget_reached_error(budget: f64, spent_micros: u64) -> String {
    format!(
        "today's {FOR_LISTING_BUDGET} (${:.2} of ${:.2} USDC) is spent; the route stays listed for free without upfront spend",
        micros_to_usdc(spent_micros),
        budget
    )
}

/// Plans a listing's `coin.dev-buy` against the optional daily listing budget (`decide.listing-budget-opt-in`).
///
/// - When `budget` is `None` (default, unlimited): runs `plan_auto_stake(inputs)` and returns its estimated total
///   USDC charge (principal + `gas_headroom_micros`) so today's spend ledger stays accurate if the owner opts in later.
/// - When `budget` is `Some(b)`: bounds `principal + gas_headroom_micros <= remaining`. Fails closed (`spend_unb = 0`)
///   when remaining budget cannot cover gas headroom or when UNB cannot be priced in USDC, letting the route list for
///   free without upfront spend.
///
/// Matches `plan_listing_dev_buy` in `spec/app/coin_auto_stake.qnt`.
pub fn plan_dev_buy(
    inputs: AutoStakeInputs,
    budget: Option<f64>,
    spent_micros: u64,
    gas_headroom_micros: u64,
) -> (AutoStakePlan, u64) {
    let zero = AutoStakePlan { swap_usdc: U256::ZERO, spend_unb: U256::ZERO };
    match budget {
        None => {
            let plan = plan_auto_stake(inputs);
            if plan.spend_unb.is_zero() {
                return (zero, 0);
            }
            let principal = unb_to_usdc_micros_ceil(plan.spend_unb, inputs.unb_per_usdc).unwrap_or(0);
            (plan, principal.saturating_add(gas_headroom_micros))
        }
        Some(b) => {
            let rem = budget_to_micros(b).saturating_sub(spent_micros);
            let principal_cap = rem.saturating_sub(gas_headroom_micros);
            if principal_cap == 0 || inputs.one_usdc.is_zero() {
                return (zero, 0);
            }
            let max_usdc_units = U256::from(principal_cap).saturating_mul(inputs.one_usdc) / U256::from(MICROS_PER_USDC);
            if max_usdc_units.is_zero() {
                return (zero, 0);
            }
            let plan = cap_auto_stake(inputs, max_usdc_units);
            if plan.spend_unb.is_zero() {
                return (zero, 0);
            }
            let Some(principal) = unb_to_usdc_micros_ceil(plan.spend_unb, inputs.unb_per_usdc) else {
                return (zero, 0);
            };
            let total = principal.saturating_add(gas_headroom_micros);
            if total > rem {
                return (zero, 0);
            }
            (plan, total)
        }
    }
}

/// Strictly reads today's listing spend from `path` (a corrupt file fails closed rather than resetting to 0).
pub fn spent_today_in(path: &Path, day: u64) -> Result<ListingSpend, String> {
    Ok(store::read_json_strict::<ListingSpend>(path, &unbrowse_files::LISTING_SPEND)?.on(day))
}

/// Strictly reads today's listing spend for the active chain.
pub fn spent_today() -> Result<ListingSpend, String> {
    let _one = LEDGER.lock().map_err(|e| e.to_string())?;
    spent_today_in(&spend_path(), today_day())
}

/// Best-effort read of today's listing spend in USDC for read-only UI/CLI display.
pub fn spent_today_usdc() -> f64 {
    spent_today().map(|s| micros_to_usdc(s.spent_micros)).unwrap_or(0.0)
}

/// Atomically reserves `amount_micros` on `day` in `path`, enforcing `budget` when `Some`.
/// Holds `store::hold_money_file` across read + check + write so concurrent processes cannot race past the cap.
pub fn reserve_in(path: &Path, day: u64, amount_micros: u64, budget: Option<f64>) -> Result<ListingSpend, String> {
    let _file = store::hold_money_file(path, store::MONEY_LOCK_WAIT)?;
    let stored = store::read_json_strict::<ListingSpend>(path, &unbrowse_files::LISTING_SPEND)?;
    // A write that began before midnight records its gas after it (`record_gas_spend`): the ledger has moved to the
    // new day by then, and a reservation for the day it left must not reset the new day's spend to its own.
    if stored.day > day {
        return Err(format!("the listing-spend ledger is already on day {}, past day {day}: nothing was reserved for a day that is over", stored.day));
    }
    let mut kept = stored.on(day);
    if let Some(b) = budget {
        let cap = budget_to_micros(b);
        if kept.spent_micros.saturating_add(amount_micros) > cap {
            return Err(budget_reached_error(b, kept.spent_micros));
        }
    }
    if amount_micros > 0 {
        kept.spent_micros = kept.spent_micros.saturating_add(amount_micros);
        store::write_json(path, &unbrowse_files::LISTING_SPEND, &kept)?;
    }
    Ok(kept)
}

/// Reconciles a previous reservation of `reserved_micros` on `day` to `actual_micros` (0 releases the reservation).
pub fn settle_in(path: &Path, day: u64, reserved_micros: u64, actual_micros: u64) -> Result<(), String> {
    if reserved_micros == actual_micros {
        return Ok(());
    }
    let _file = store::hold_money_file(path, store::MONEY_LOCK_WAIT)?;
    let mut kept = store::read_json_strict::<ListingSpend>(path, &unbrowse_files::LISTING_SPEND)?;
    if kept.day != day {
        return Ok(());
    }
    if actual_micros < reserved_micros {
        kept.spent_micros = kept.spent_micros.saturating_sub(reserved_micros - actual_micros);
    } else {
        kept.spent_micros = kept.spent_micros.saturating_add(actual_micros - reserved_micros);
    }
    store::write_json(path, &unbrowse_files::LISTING_SPEND, &kept)
}

/// Records real gas spent on a listing write in today's ledger (best-effort when uncapped, atomic under `hold_money_file`).
pub fn record_gas_spend(day: u64, gas_wei: U256) {
    let micros = gas_wei_to_micros(gas_wei);
    if micros == 0 {
        return;
    }
    let Ok(_one) = LEDGER.lock() else { return };
    let _ = reserve_in(&spend_path(), day, micros, None);
}

/// Fail-closed reservation handle for a listing's upfront dev-buy + gas spend.
/// Dropping without calling `release()` or `commit_actual()` leaves the reservation on disk so a crash or unsettled
/// write never undercounts against the owner's daily listing budget.
pub struct ListingHold {
    path: PathBuf,
    day: u64,
    reserved_micros: u64,
}

impl ListingHold {
    pub fn reserve(amount_micros: u64, budget: Option<f64>) -> Result<Self, String> {
        let _one = LEDGER.lock().map_err(|e| e.to_string())?;
        let path = spend_path();
        let day = today_day();
        reserve_in(&path, day, amount_micros, budget)?;
        Ok(Self { path, day, reserved_micros: amount_micros })
    }

    /// Reconciles the reservation to the actual total USDC micro-units spent (principal + gas; 0 releases it).
    pub fn commit_actual(self, actual_micros: u64) {
        if let Ok(_one) = LEDGER.lock() {
            let _ = settle_in(&self.path, self.day, self.reserved_micros, actual_micros);
        }
    }

    /// Leaves the full reservation recorded on disk (e.g. an unsettled write that may still land).
    pub fn keep_reserved(self) {}
}

/// Estimates conservative live-chain gas headroom in micro-USDC for a dev-buy sequence (`Listings.show` / swap /
/// `launch` / `stake`). Returns `0` on the devnet where gas is not real USDC.
pub async fn estimate_dev_buy_gas_micros() -> u64 {
    if chain::live().is_none() {
        return 0;
    }
    let p = alloy::providers::ProviderBuilder::new().connect_http(chain::url());
    let Ok(price) = chain::gas_price(&p).await else {
        // Fail conservatively with $0.05 headroom if gas price cannot be read.
        return 50_000;
    };
    let est_wei = U256::from(price).saturating_mul(U256::from(chain::WRITE_GAS)).saturating_mul(U256::from(2u64));
    gas_wei_to_micros(est_wei)
}

/// Runs a listing gas write (`postRoot`, `Listings.show`, `relistEntry`) within the opt-in daily listing budget
/// (`rpc::within_budget`), recording the gas spent on a live network into `<chain>/listing-spend.json`.
pub async fn within_listing_gas_budget<T, F>(work: F) -> Result<T, String>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    if chain::live().is_none() {
        return work.await;
    }
    let budget = store::load_settings().listing_budget();
    let spent = spent_today()?;
    let cap_wei = match budget {
        None => U256::MAX,
        Some(b) => {
            let rem = remaining_micros(Some(b), spent.spent_micros).unwrap_or(0);
            if rem == 0 {
                return Err(budget_reached_error(b, spent.spent_micros));
            }
            micros_to_gas_wei(rem)
        }
    };
    let (res, gas_spent) = rpc::within_budget(cap_wei, work).await;
    if !gas_spent.is_zero() {
        record_gas_spend(spent.day, gas_spent);
    }
    match res {
        Ok(v) => Ok(v),
        Err(e) if budget.is_some() && e.contains("left of the budget it is held to") => {
            Err(budget_reached_error(budget.unwrap_or(0.0), spent.spent_micros.saturating_add(gas_wei_to_micros(gas_spent))))
        }
        Err(e) => Err(e),
    }
}

/// Whether the owner's settings and remaining daily listing budget permit upfront listing spend right now,
/// independent of whether the wallet currently holds funds (`decide.delist-on-failure-and-backfill-listing`).
pub fn upfront_listing_allowed_by_settings() -> bool {
    let s = store::load_settings();
    if s.coin_dev_buy_bps == 0 {
        return false;
    }
    let budget = s.listing_budget();
    let Ok(spent) = spent_today() else {
        return false;
    };
    !budget.is_some_and(|b| remaining_micros(Some(b), spent.spent_micros) == Some(0))
}

/// Whether this node should spend upfront gas/USDC on eager `Listings.show` + `coin.dev-buy` for a listing right now.
///
/// Returns `false` (free listing mode — zero upfront spend, route earns USDC directly via `Listings.showAndClaim`)
/// when any of the following hold:
/// - `coin_dev_buy_bps == 0` (owner disabled automatic dev-buy);
/// - the owner opted in to a daily listing budget (`listing_budget_usdc_per_day`) that is `$0` or exhausted;
/// - on a live chain, the wallet is short of gas (`gas_short` is `Some`);
/// - the wallet holds `$0` / no spendable balance above the gas reserve + dust floor for `plan_dev_buy`.
pub async fn wallet_can_fund_upfront_listing(chain: &chain::Chain, keys: &(dyn KeyStore + Sync)) -> bool {
    if !upfront_listing_allowed_by_settings() {
        return false;
    }
    let s = store::load_settings();
    let budget = s.listing_budget();
    let Ok(spent) = spent_today() else {
        return false;
    };
    if chain::live().is_some() && !matches!(chain::gas_short(keys).await, Ok(None)) {
        return false;
    }
    let Ok(inputs) = chain::coins::auto_stake_inputs(chain, keys, s.coin_dev_buy_bps).await else {
        return false;
    };
    let gas_headroom = estimate_dev_buy_gas_micros().await;
    let (plan, _) = plan_dev_buy(inputs, budget, spent.spent_micros, gas_headroom);
    !plan.spend_unb.is_zero()
}

/// Whether a live-chain `postRoot` write is allowed under the opt-in daily listing budget (true when uncapped, on
/// devnet, or when the opt-in budget has remaining room above zero).
pub fn allows_root_post_gas() -> Result<bool, String> {
    if chain::live().is_none() {
        return Ok(true);
    }
    let budget = store::load_settings().listing_budget();
    if budget.is_none() {
        return Ok(true);
    }
    let spent = spent_today()?;
    Ok(allows_upfront_spend(budget, spent.spent_micros, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_inputs(held_unb_whole: u64, wallet_usdc_dollars: u64) -> AutoStakeInputs {
        let one_unb = U256::from(10u64).pow(U256::from(18u64));
        let one_usdc = U256::from(1_000_000u64);
        AutoStakeInputs {
            held_unb: U256::from(held_unb_whole) * one_unb,
            wallet_usdc: U256::from(wallet_usdc_dollars) * one_usdc,
            gas_reserve_usdc: U256::from(250_000u64), // $0.25
            unb_per_usdc: U256::from(1_000u64) * one_unb, // 1000 UNB per $1
            one_usdc,
            min_swap_usdc: U256::from(50_000u64), // $0.05
            bps: 100, // 1%
        }
    }

    /// Opt-in daily listing budget caps dev-buy + listing gas in exact micro-USDC, fails closed on corrupt ledger,
    /// and resets cleanly on the next UTC day.
    #[test]
    fn listing_spend_ledger_caps_dev_buy_and_gas_and_resets_next_day() {
        let home = store::scratch_home("listing-budget-ledger");
        let path = home.join("devnet/listing-spend.json");
        let day = 20_450;

        // Default (budget = None): unlimited spend still records to the daily ledger.
        let inputs = sample_inputs(0, 500); // 1% of ~$499.75 ≈ $5.00
        let (uncapped_plan, uncapped_est) = plan_dev_buy(inputs, None, 0, 10_000);
        assert!(!uncapped_plan.spend_unb.is_zero(), "default uncapped mode plans full 1% dev-buy");
        assert!(uncapped_est > 4_900_000, "uncapped estimate tracks ~5 USDC + gas: {uncapped_est}");
        let rec = reserve_in(&path, day, 1_500_000, None).unwrap();
        assert_eq!(rec.spent_micros, 1_500_000);

        // Opt-in budget ($2.00/day): with $1.50 already spent today, only $0.50 remains (dev-buy capped to $0.49 + $0.01 gas).
        let (capped_plan, capped_est) = plan_dev_buy(inputs, Some(2.0), rec.spent_micros, 10_000);
        assert!(!capped_plan.spend_unb.is_zero(), "remaining $0.50 still funds a capped dev-buy");
        assert!(capped_est <= 500_000, "capped dev-buy + gas never exceeds remaining $0.50: {capped_est}");
        assert!(capped_plan.swap_usdc <= U256::from(490_000u64), "swap is capped within remaining principal");

        // Reserving past $2.00 is refused atomically without mutating disk.
        let over = reserve_in(&path, day, 600_000, Some(2.0)).unwrap_err();
        assert!(stopped_for_budget(&over), "refusal names the daily listing budget: {over}");
        assert_eq!(spent_today_in(&path, day).unwrap().spent_micros, 1_500_000, "refused write mutates nothing");

        // Reserving within $2.00 succeeds, then settling downward reconciles to actual cost.
        reserve_in(&path, day, 500_000, Some(2.0)).unwrap();
        assert_eq!(spent_today_in(&path, day).unwrap().spent_micros, 2_000_000);
        settle_in(&path, day, 500_000, 420_000).unwrap();
        assert_eq!(spent_today_in(&path, day).unwrap().spent_micros, 1_920_000);

        // Once full $2.00 is spent, plan_dev_buy returns zero (route still lists for free).
        reserve_in(&path, day, 80_000, Some(2.0)).unwrap();
        let (after_cap, after_est) = plan_dev_buy(inputs, Some(2.0), 2_000_000, 10_000);
        assert!(after_cap.spend_unb.is_zero() && after_cap.swap_usdc.is_zero() && after_est == 0);
        assert!(!allows_upfront_spend(Some(2.0), 2_000_000, 1));

        // Next UTC day resets daily listing spend to 0.
        assert_eq!(spent_today_in(&path, day + 1).unwrap().spent_micros, 0);
        assert!(allows_upfront_spend(Some(2.0), 0, 10_000));

        // Corrupt ledger fails closed (never treated as fresh $0 day).
        std::fs::write(&path, b"{ corrupt").unwrap();
        assert!(spent_today_in(&path, day).is_err());
        assert!(reserve_in(&path, day, 10_000, Some(2.0)).is_err());
    }

    /// A $0 wallet (no money) or a wallet whose daily listing budget is $0 / spent skips dev-buy and upfront gas
    /// cleanly so routes still list for free and earn USDC directly.
    #[test]
    fn zero_money_or_spent_budget_lists_free_without_upfront_spend() {
        let zero_wallet = sample_inputs(0, 0);
        // $0 wallet with uncapped default: plans zero swap and zero UNB spend (free listing, earns USDC directly).
        let (p0, c0) = plan_dev_buy(zero_wallet, None, 0, 10_000);
        assert!(p0.spend_unb.is_zero() && p0.swap_usdc.is_zero() && c0 == 0, "$0 wallet spends nothing upfront");

        // Funded wallet with $0 opt-in daily listing budget: plans zero upfront spend.
        let funded = sample_inputs(5_000, 500);
        let (p_zero_budget, c_zero_budget) = plan_dev_buy(funded, Some(0.0), 0, 10_000);
        assert!(
            p_zero_budget.spend_unb.is_zero() && p_zero_budget.swap_usdc.is_zero() && c_zero_budget == 0,
            "$0 daily listing budget skips dev-buy so routes list free"
        );
        assert!(!allows_upfront_spend(Some(0.0), 0, 1));

        // Funded wallet whose $1.00 daily listing budget is exhausted: skips dev-buy so additional routes list free.
        let (p_spent, c_spent) = plan_dev_buy(funded, Some(1.0), 1_000_000, 10_000);
        assert!(p_spent.spend_unb.is_zero() && p_spent.swap_usdc.is_zero() && c_spent == 0);

        // Unpriceable pool (unb_per_usdc == 0) with active USDC budget fails closed to zero spend (never overshoots budget).
        let mut unpriced = funded;
        unpriced.unb_per_usdc = U256::ZERO;
        let (p_unpriced, c_unpriced) = plan_dev_buy(unpriced, Some(5.0), 0, 10_000);
        assert!(p_unpriced.spend_unb.is_zero() && p_unpriced.swap_usdc.is_zero() && c_unpriced == 0);

        // Gas wei <-> micro-USDC conversion rounds charges up and never undercounts.
        assert_eq!(gas_wei_to_micros(U256::ZERO), 0);
        assert_eq!(gas_wei_to_micros(U256::from(1u64)), 1, "1 wei rounds up to 1 micro-USDC");
        assert_eq!(gas_wei_to_micros(micros_to_gas_wei(25_000)), 25_000);
    }

    /// A reservation for a day the ledger has moved past leaves the new day's spend standing: a listing write that
    /// began before midnight records its gas after it, and that must not wipe what the new day has spent (and so
    /// let the new day spend its budget twice).
    #[test]
    fn a_reservation_for_a_day_that_is_over_does_not_wipe_the_new_days_spend() {
        let home = store::scratch_home("listing-budget-past-day");
        let path = home.join("devnet/listing-spend.json");
        reserve_in(&path, 20_451, 1_500_000, Some(2.0)).unwrap();
        assert!(reserve_in(&path, 20_450, 10_000, None).is_err(), "the day that is over reserves nothing");
        assert_eq!(spent_today_in(&path, 20_451).unwrap().spent_micros, 1_500_000, "the new day's spend stands");
    }
}
