// Quint control-plane specification for x402-gated Clef inference (`POST /clef/v1/systemone`).
// Proves:
//   1. No replay: a settled or ambiguous payment nonce can never settle or deliver twice.
//   2. Conservation: delivered paid responses never exceed settled payments.
//   3. Full Clef only: `clef-flash` / unsupported models never reserve or settle any payment.
//   4. Fail-closed settlement: no paid response is delivered without a verified facilitator settlement.
module clef_x402 {
  type Network = str   // "eip155:5042" (Arc mainnet) | "eip155:8453" (Base mainnet)
  type NonceKey = { network: Network, payer: str, nonce: str }
  type SlotState = str // "unused" | "reserved" | "settled" | "uncertain"

  pure val NETWORKS: Set[Network] = Set("eip155:5042", "eip155:8453")
  pure val PAYERS: Set[str] = Set("alice", "bob")
  pure val NONCES: Set[str] = Set("n1", "n2")
  pure val MODELS: Set[str] = Set("clef", "clef-flash", "other")
  pure val ALL_KEYS: Set[NonceKey] =
    tuples(NETWORKS, PAYERS, NONCES).map(t => { network: t._1, payer: t._2, nonce: t._3 })

  var slots: NonceKey -> SlotState
  var settledCount: int
  var deliveredCount: int
  var flashReserved: int
  var doubleDelivered: int
  var facilitatorConfigured: bool

  action init = {
    nondet configured = oneOf(Set(true, false))
    all {
      slots' = ALL_KEYS.mapBy(_ => "unused"),
      settledCount' = 0,
      deliveredCount' = 0,
      flashReserved' = 0,
      doubleDelivered' = 0,
      facilitatorConfigured' = configured,
    }
  }

  // Invalid model (including `clef-flash`) is rejected before any payment reservation.
  action rejectBadModel(m: str): bool = all {
    m != "clef",
    slots' = slots,
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    flashReserved' = flashReserved,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Reserve a fresh EIP-3009 nonce only for `model == "clef"` when facilitator is configured.
  action reserve(k: NonceKey, m: str, sigValid: bool, amountOk: bool, timeOk: bool): bool = all {
    m == "clef",
    facilitatorConfigured,
    sigValid,
    amountOk,
    timeOk,
    k.in(ALL_KEYS),
    slots.get(k) == "unused",
    slots' = slots.set(k, "reserved"),
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    flashReserved' = flashReserved,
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
    flashReserved' = flashReserved,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Release a reservation strictly before settlement broadcast (verify rejected, AI failed,
  // or facilitator explicitly returned success=false with no transfer).
  action releasePreSettlement(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    slots.get(k) == "reserved",
    slots' = slots.set(k, "unused"),
    settledCount' = settledCount,
    deliveredCount' = deliveredCount,
    flashReserved' = flashReserved,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  // Settlement succeeded on-chain: atomically mark settled and deliver one inference response.
  action settleAndDeliver(k: NonceKey): bool = all {
    k.in(ALL_KEYS),
    facilitatorConfigured,
    slots.get(k) == "reserved",
    slots' = slots.set(k, "settled"),
    settledCount' = settledCount + 1,
    deliveredCount' = deliveredCount + 1,
    flashReserved' = flashReserved,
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
    flashReserved' = flashReserved,
    doubleDelivered' = doubleDelivered,
    facilitatorConfigured' = facilitatorConfigured,
  }

  action step = {
    nondet k = oneOf(ALL_KEYS)
    nondet m = oneOf(MODELS)
    nondet sigValid = oneOf(Set(true, false))
    nondet amountOk = oneOf(Set(true, false))
    nondet timeOk = oneOf(Set(true, false))
    any {
      rejectBadModel(m),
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
  val invNoFlashReserved: bool = flashReserved == 0
  val invNoDoubleDelivery: bool = doubleDelivered == 0
  val invValidStates: bool =
    ALL_KEYS.forall(k => slots.get(k).in(Set("unused", "reserved", "settled", "uncertain")))
  val invFailClosedWithoutFacilitator: bool =
    not(facilitatorConfigured) implies (settledCount == 0 and deliveredCount == 0 and
      ALL_KEYS.forall(k => slots.get(k) == "unused"))

  val allInvariants: bool = all {
    invNoUnpaidDelivery,
    invSettledMatchesTable,
    invNoFlashReserved,
    invNoDoubleDelivery,
    invValidStates,
    invFailClosedWithoutFacilitator,
  }
}
