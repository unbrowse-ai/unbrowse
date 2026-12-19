# Account linking

## Domain

### A local agent can request a link

```quint
type Phase = SignedOut | Pending | Linked | Failed
type Signup = { phase: Phase, ownerVerified: bool }
pure val initial: Signup = { phase: SignedOut, ownerVerified: false }
```

## Story: Link an account

### Starting signup never approves it

```quint
pure def canStart(s: Signup): bool = s.phase == SignedOut or s.phase == Failed
pure def start(s: Signup): Signup = { ...s, phase: Pending }
```

### Only a verified link can finish signup

```quint
pure def canFinish(s: Signup, verified: bool): bool = s.phase == Pending
pure def finish(s: Signup, verified: bool): Signup =
  { phase: if (verified) Linked else Failed, ownerVerified: verified }
pure def alwaysVerified(s: Signup): bool = (s.phase == Linked) == s.ownerVerified
```
