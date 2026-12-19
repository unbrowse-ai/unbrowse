# Public Clef decisions

## Domain

### Each request starts without a charge

```quint
type Result = Pending | Invalid | Limited | Infer | PaymentRequired
type Decision = { result: Result, charged: bool }
pure val initial: Decision = { result: Pending, charged: false }
```

## Story: Request a decision

### Validation and rate limits determine admission

```quint
pure def canAdmit(s: Decision, valid: bool, limited: bool): bool = s.result == Pending
pure def admit(s: Decision, valid: bool, limited: bool): Decision =
  { ...s, result: if (not(valid)) Invalid else if (limited) Limited else Infer }
pure def alwaysFree(s: Decision): bool = not(s.charged) and s.result != PaymentRequired
```
