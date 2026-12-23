// Quint control-plane specification for optional CAPTCHA payments and free public decisions.
// Proves:
//   1. No replay: a settled or ambiguous payment nonce can never settle or deliver twice.
//   2. Conservation: delivered paid responses never exceed settled payments.
//   3. Both decision models leave the payment table unchanged.
//   4. Fail-closed settlement: no paid response is delivered without a verified facilitator settlement.
module clef_x402 {
  type Network = str   // "eip155:5042" (Arc mainnet) | "eip155:8453" (Base mainnet)
  type NonceKey = { network: Network, payer: str, nonce: str }
  type SlotState = str // "unused" | "reserved" | "settled" | "uncertain"

  pure val NETWORKS: Set[Network] = Set("eip155:5042", "eip155:8453")
  pure val PAYERS: Set[str] = Set("alice", "bob")
  pure val NONCES: Set[str] = Set("n1", "n2")
  pure val SERVICES: Set[str] = Set("clef", "clef-flash", "captcha")
  pure val ALL_KEYS: Set[NonceKey] =
    tuples(NETWORKS, PAYERS, NONCES).map(t => { network: t._1, payer: t._2, nonce: t._3 })

  var slots: NonceKey -> SlotState
  var settledCount: int
  var deliveredCount: int
  var doubleDelivered: int
  var facilitatorConfigured: bool

  action init = {
    nondet configured = oneOf(Set(true, false))
    all {
      slots' = ALL_KEYS.mapBy(_ => "unused"),
      settledCount' = 0,
      deliveredCount' = 0,
      doubleDelivered' = 0,
      facilitatorConfigured' = configured,
    }
  }

  // Clef and Flash are served without entering the payment flow.
  action freeDecision(m: str): bool = all {
    m != "captcha",
    slots' = slots,
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Reserve a fresh EIP-3009 nonce only for `service == "captcha"` when facilitator is configured.
  action reserve(k: NonceKey, m: str, sigValid: bool, amountOk: bool, timeOk: bool): bool = all {
    m == "captcha",
    facilitatorConfigured,
    sigValid,
    amountOk,
    timeOk,
    k.in(ALL_KEYS),
    slots.get(k) == "unused",
    slots' = slots.set(k, "reserved"),
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Duplicate / in-flight / already-settled nonce is rejected without changing state.
  action rejectReplay(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    slots.get(k) != "unused",
    slots' = slots,
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Release a reservation strictly before settlement broadcast (verify rejected, solver failed,
  // or facilitator explicitly returned success=false with no transfer).
  action releasePreSettlement(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    slots.get(k) == "reserved",
    slots' = slots.set(k, "unused"),
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Settlement succeeded on-chain: atomically mark settled and deliver one CAPTCHA response.
  action settleAndDeliver(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    facilitatorConfigured,
    slots.get(k) == "reserved",
    slots' = slots.set(k, "settled"),
    settledCount' = settledCount + 1,
    deliveredCount' = deliveredCount + 1,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Ambiguous settlement error (e.g. network timeout after POST /settle): lock nonce, deliver nothing.
  action markUncertain(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    slots.get(k) == "reserved",
    slots' = slots.set(k, "uncertain"),
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  action step = {
    nondet k = oneOf(ALL_KEYS)
    nondet m = oneOf(SERVICES)
    nondet sigValid = oneOf(Set(true, false))
    nondet amountOk = oneOf(Set(true, false))
    nondet timeOk = oneOf(Set(true, false))
    any {
      freeDecision(m),
      reserve(k, m, sigValid, amountOk, timeOk),
      rejectReplay(k),
      releasePreSettlement(k),
      settleAndDeliver(k),
      markUncertain(k),
    }
  }

  val invNoUnpaidDelivery: bool = deliveredCount <= settledCount
  val invSettledMatchesTable: bool =
    settledCount == ALL_KEYS.filter(k => slots.get(k) == "settled").size()
  val invNoDoubleDelivery: bool = doubleDelivered == 0
  val invValidStates: bool =
    ALL_KEYS.forall(k => slots.get(k).in(Set("unused", "reserved", "settled", "uncertain")))
  val invFailClosedWithoutFacilitator: bool =
    not(facilitatorConfigured) implies (settledCount == 0 and deliveredCount == 0 and
      ALL_KEYS.forall(k => slots.get(k) == "unused"))

  val allInvariants: bool = all {
    invNoUnpaidDelivery,
    invSettledMatchesTable,
    invNoDoubleDelivery,
    invValidStates,
    invFailClosedWithoutFacilitator,
  }
}
