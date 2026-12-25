# Local release

## Domain

### Release evidence

```quint
type Cut = { available: bool, appleReady: bool, matched: bool, published: bool }
pure val initial: Cut = { available: false, appleReady: false, matched: false, published: false }
```

## Story: Publish a hosted candidate

### Check availability and notarization before uploading

```quint
pure def canPrepare(s: Cut, unused: bool, ready: bool): bool = not(s.published)
pure def prepare(s: Cut, unused: bool, ready: bool): Cut =
  { ...s, available: unused, appleReady: ready, matched: false }
```

### Compare hosted bytes with local checksums

```quint
pure def canVerify(s: Cut, equal: bool): bool = s.available and s.appleReady and not(s.published)
pure def verify(s: Cut, equal: bool): Cut = { ...s, matched: equal }
```

### Require an unused version and checked downloads

```quint
pure def canPublish(s: Cut): bool = s.available and s.appleReady and s.matched and not(s.published)
pure def publish(s: Cut): Cut = { ...s, published: true }
pure def alwaysChecked(s: Cut): bool = not(s.published) or (s.available and s.appleReady and s.matched)
```
