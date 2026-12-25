# Explicit reads

## Story: A caller supplies inputs to a parameterized read

### Send only after binding at least one supplied name

```quint
type ReadAttempt = { supplied: bool, matched: bool, sent: bool }
pure val initial: ReadAttempt = { supplied: false, matched: false, sent: false }
pure def replay(s: ReadAttempt, supplied: bool, matched: bool): ReadAttempt =
  { supplied: supplied, matched: matched, sent: not(supplied) or matched }
pure def alwaysBound(s: ReadAttempt): bool = not(s.sent and s.supplied) or s.matched
```
