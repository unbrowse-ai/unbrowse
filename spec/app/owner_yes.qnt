// The owner's yes (unbrowse-node/app/src/owner_dialog.rs), as a state machine: one question, every way the owner can
// answer it, and what settles it.
//
// Lewis, 9 December 2026: "make unbrowse not be restricted by dialogues throughout, especially in headless mode - it
// must be independent of the UI". So:
//   1. A question with an owner passphrase set waits on `unbrowse-node confirm` from any terminal from the moment it is
//      asked, whatever a screen shows (`terminalOpen`), in headless mode or not, from the node or a shell's command.
//   2. A dialog is one more way in, never the only one: its Allow is a yes, its Cancel a no, and an end that is no answer
//      of the owner's (no one at the screen, killed, crashed) settles nothing while the terminal waits.
//   3. Only a dialog's Allow or the right passphrase (checked by the process it was typed into, which hands a parked
//      question only a yes sealed with the node's key for that question's own words) ever allows.
//   4. A question is settled once; the wait running out is a no.
//   5. With no passphrase set, only a dialog can answer: one that ends unanswered is a no, and no dialog is a refusal.
module owner_yes {
  type Status = str
  pure val PENDING: Status = "pending"
  pure val ALLOWED: Status = "allowed"
  pure val REFUSED: Status = "refused"

  // What the world holds for this question.
  var passphraseSet: bool
  var screen: bool // a dialog can be shown (a session with a display, headless mode off)
  var dialogUp: bool
  var terminalOpen: bool // `confirm` (or the command's own terminal) can answer it
  var status: Status
  var settledBy: str
  var wrongTries: int
  var timeLeft: int

  pure val TRIES_PER_QUESTION: int = 3
  pure val WAIT: int = 4

  action init = all {
    nondet p = Set(true, false).oneOf()
    nondet s = Set(true, false).oneOf()
    all {
      passphraseSet' = p,
      screen' = s,
      dialogUp' = s,
      // Rule 1: the terminal is open from the start whenever a passphrase can be checked, screen or none.
      terminalOpen' = p,
      // Rule 5: nothing can answer: refused there and then.
      status' = if (not(p) and not(s)) REFUSED else PENDING,
      settledBy' = if (not(p) and not(s)) "nothing-can-answer" else "",
      wrongTries' = 0,
      timeLeft' = WAIT,
    }
  }

  action settle(outcome: Status, by: str): bool = all {
    status' = outcome,
    settledBy' = by,
    dialogUp' = false, // the answer that settles it closes the dialog
    terminalOpen' = false, // and the question stops waiting on `confirm`
    passphraseSet' = passphraseSet,
    screen' = screen,
    wrongTries' = wrongTries,
    timeLeft' = timeLeft,
  }

  action dialogAllow = all { status == PENDING, dialogUp, settle(ALLOWED, "dialog-allow") }
  action dialogCancel = all { status == PENDING, dialogUp, settle(REFUSED, "dialog-cancel") }

  // Rule 2: a dialog that ends with no answer of the owner's.
  action dialogUnanswered = all {
    status == PENDING,
    dialogUp,
    if (terminalOpen) all {
      dialogUp' = false,
      status' = status,
      settledBy' = settledBy,
      terminalOpen' = terminalOpen,
      passphraseSet' = passphraseSet,
      screen' = screen,
      wrongTries' = wrongTries,
      timeLeft' = timeLeft,
    } else settle(REFUSED, "dialog-unanswered"),
  }

  action rightPassphrase = all { status == PENDING, terminalOpen, settle(ALLOWED, "passphrase") }
  action enterAlone = all { status == PENDING, terminalOpen, settle(REFUSED, "terminal-refused") }

  action wrongPassphrase = all {
    status == PENDING,
    terminalOpen,
    if (wrongTries + 1 >= TRIES_PER_QUESTION) all {
      status' = REFUSED,
      settledBy' = "wrong-passphrases",
      dialogUp' = false,
      terminalOpen' = false,
      passphraseSet' = passphraseSet,
      screen' = screen,
      wrongTries' = wrongTries + 1,
      timeLeft' = timeLeft,
    } else all {
      status' = status,
      settledBy' = settledBy,
      dialogUp' = dialogUp,
      terminalOpen' = terminalOpen,
      passphraseSet' = passphraseSet,
      screen' = screen,
      wrongTries' = wrongTries + 1,
      timeLeft' = timeLeft,
    },
  }

  // Rule 3: an answer no key sealed, or one sealed for other words (a parked question rewritten to read milder), is
  // thrown away: nothing changes.
  action forgedAnswer = all {
    status == PENDING,
    status' = status,
    settledBy' = settledBy,
    dialogUp' = dialogUp,
    terminalOpen' = terminalOpen,
    passphraseSet' = passphraseSet,
    screen' = screen,
    wrongTries' = wrongTries,
    timeLeft' = timeLeft,
  }

  action tick = all {
    status == PENDING,
    if (timeLeft <= 1) settle(REFUSED, "out-of-time") else all {
      timeLeft' = timeLeft - 1,
      status' = status,
      settledBy' = settledBy,
      dialogUp' = dialogUp,
      terminalOpen' = terminalOpen,
      passphraseSet' = passphraseSet,
      screen' = screen,
      wrongTries' = wrongTries,
    },
  }

  action settled = all {
    status != PENDING,
    status' = status,
    settledBy' = settledBy,
    dialogUp' = dialogUp,
    terminalOpen' = terminalOpen,
    passphraseSet' = passphraseSet,
    screen' = screen,
    wrongTries' = wrongTries,
    timeLeft' = timeLeft,
  }

  action step = any { dialogAllow, dialogCancel, dialogUnanswered, rightPassphrase, enterAlone, wrongPassphrase, forgedAnswer, tick, settled }

  // Rule 1: independent of the UI. While a question with a passphrase set waits, `confirm` can answer it, whatever the
  // dialog does.
  val terminalAlwaysAnswers = (status == PENDING and passphraseSet) implies terminalOpen

  // Rule 3: only the owner's proof allows.
  val onlyTheOwnerAllows = status == ALLOWED implies Set("dialog-allow", "passphrase").contains(settledBy)

  // Rule 2: a dialog no one answered never settles a question the terminal waits on.
  val anUnansweredDialogNeverStrandsTheTerminal = settledBy == "dialog-unanswered" implies not(passphraseSet)

  // Wrong passphrases never allow, and too many refuse.
  val wrongTriesBounded = wrongTries <= TRIES_PER_QUESTION and (wrongTries >= TRIES_PER_QUESTION implies status == REFUSED)

  // Rule 4: once settled, nothing waits on it.
  val settledWaitsOnNothing = status != PENDING implies (not(dialogUp) and not(terminalOpen))

  // Rule 5: with no passphrase and no screen, nothing pends.
  val nothingToAnswerRefuses = (not(passphraseSet) and not(screen)) implies status == REFUSED

  val safe = terminalAlwaysAnswers and onlyTheOwnerAllows and anUnansweredDialogNeverStrandsTheTerminal and wrongTriesBounded and settledWaitsOnNothing and nothingToAnswerRefuses
}
