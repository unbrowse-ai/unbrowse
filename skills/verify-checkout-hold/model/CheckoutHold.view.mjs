export const title = "Checkout Hold, Card Fill & Proxy Egress Linearization";

export const colors = {
  idle: "blue",
  hold: "orange",
  approval: "purple",
  corrupt: "yellow",
  violation: "pink",
};

// Matches NodeRead in CheckoutHold.tla 1-to-1 (payhold.rs:97-130)
const nodeRead = (v) => {
  if (v.diskState === "empty") {
    if (v.knownValid) return { ok: true, held: v.knownHeld, seq: v.knownSeq };
    return { ok: true, held: false, seq: 0 };
  }
  if (v.diskState === "corrupt") {
    return { ok: false, held: true, seq: v.knownValid ? v.knownSeq : 0 };
  }
  // diskState === "valid"
  if (v.knownValid && v.diskSeq < v.knownSeq) {
    return { ok: true, held: v.knownHeld, seq: v.knownSeq };
  }
  return { ok: true, held: v.diskHeld, seq: v.diskSeq };
};

const nodeEffectiveHeld = (v) => {
  const r = nodeRead(v);
  return !r.ok || r.held;
};

const breaksRollback = (v) =>
  v.knownValid && v.knownHeld && !v.knownHoldDismissed && !nodeEffectiveHeld(v);

const breaksProxyWrite = (v) => {
  const r = nodeRead(v);
  return v.proxyPhase === "writing" && r.ok && r.held;
};

const breaksCliDismissAll = (v) =>
  v.cliDismissedAll && v.diskState === "valid" && nodeEffectiveHeld(v);

export const state = (v) => {
  if (v.filledUnheld) return "Card filled while no valid hold is active";
  if (v.beganOnCorrupt) return "Hold begin returned Ok on corrupt file";
  if (v.filledAfterDismissal) return "Card filled after owner dismissed hold";
  if (breaksRollback(v)) return "Known hold cleared by replay";
  if (breaksProxyWrite(v)) return "Other browser writing during active hold";
  if (breaksCliDismissAll(v)) return "CLI dismiss-all ignored by running node";

  const r = nodeRead(v);
  if (!r.ok) return "Corrupt hold file (fail closed)";
  if (v.commitLock === "begin_odd") return "Beginning hold (draining proxy writes)";
  if (v.commitLock === "release_odd") return "Releasing hold (draining proxy writes)";
  if (r.held) {
    if (v.cardPhase === "asking_owner") return "Hold active, awaiting owner card yes";
    if (v.cardPhase === "ready_to_fill") return "Hold active, card approved";
    if (v.cardPhase === "filled") return "Hold active, card filled";
    return "Hold active";
  }
  if (v.ownerDismissed && v.cardApproved) {
    return v.cardPhase === "ready_to_fill"
      ? "Hold dismissed, card fill still armed"
      : "Hold dismissed, stale card approval kept";
  }
  if (v.proxyPhase === "writing") return "No hold, other browser writing";
  return "No hold, idle";
};

export const group = (v) => {
  if (
    v.filledUnheld ||
    v.beganOnCorrupt ||
    v.filledAfterDismissal ||
    breaksRollback(v) ||
    breaksProxyWrite(v) ||
    breaksCliDismissAll(v)
  ) {
    return "violation";
  }
  const r = nodeRead(v);
  if (!r.ok) return "corrupt";
  if (v.cardPhase === "asking_owner" || v.cardPhase === "ready_to_fill") return "approval";
  if (r.held) return "hold";
  return "idle";
};

export const step = (action, from, to) => {
  switch (action) {
    case "ProxyAuthorize":
      return "other browser authorizes tunnel";
    case "ProxyStartMay":
      return "other browser starts proxy write check";
    case "ProxyCheckGen":
      return to.proxyPhase === "writing"
        ? "other browser enters proxy write"
        : "proxy sees hold commit and retries";
    case "ProxyFinishWrite":
      return "other browser finishes proxy write";
    case "ProxyRecheck":
      return to.proxyPhase === "idle"
        ? "proxy closes refused tunnel"
        : "proxy re-authorizes tunnel";
    case "BeginHoldEnter":
      return "card fill begins checkout hold";
    case "BeginHoldApply":
      return from.diskState === "corrupt"
        ? "hold begin returns Ok on corrupt file"
        : "checkout hold committed to disk";
    case "OwnerApproveCard":
      return "owner approves card fill";
    case "OwnerDeclineCard":
      return "owner declines card";
    case "FillCardIntoPage":
      return "node types card digits into page";
    case "OwnerReleaseEnter":
      return "owner starts checkout release";
    case "ReleaseHoldApply":
      return "owner releases checkout hold";
    case "WarnHeldSite":
      return "node records checkout warning (seq + 1)";
    case "CaptureSealedCopy":
      return null;
    case "ExternalCorruptFile":
      return "checkout-holds.json corrupted on disk";
    case "ExternalDeleteFile":
      return "checkout-holds.json deleted on disk";
    case "ExternalRollbackFile":
      return "captured checkout-holds.json replayed";
    case "CliDismissAllOnCorrupt":
      return "shell CLI runs checkout dismiss all";
    case "BoundsStutter":
      return null;
    default:
      return action;
  }
};
