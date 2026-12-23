# Login lifecycle

## Story: Archive an outdated password without losing the account

> As the owner I want a confirmed obsolete password archived and automatic imports blocked until I replace or explicitly restore it.

### A saved password has independent second factors

```quint
type Login = { retired: bool, archived: bool, password: bool, code: bool, keychain: bool, revision: int }
pure val initial: Login = { retired: false, archived: false, password: true, code: true, keychain: true, revision: 0 }
pure val confirmedValues = Set(false, true)
pure val versionValues = Set(0, 1, 2)
pure def canRetire(l: Login, confirmed: bool, version: int): bool =
  confirmed and version == l.revision and not(l.retired) and l.password
pure def retire(l: Login, confirmed: bool, version: int): Login =
  { ...l, retired: true, archived: true, password: false }
pure def canReplace(l: Login): bool = l.retired
pure def replace(l: Login): Login =
  { ...l, retired: false, archived: false, password: true, revision: l.revision + 1 }
pure val ownerValues = Set(false, true)
pure def canRestore(l: Login, owner: bool): bool = owner and l.retired and l.archived
pure def restore(l: Login, owner: bool): Login =
  { ...l, retired: false, archived: false, password: true, revision: l.revision + 1 }
pure def alwaysArchiveIsInactive(l: Login): bool = l.archived == l.retired
pure def alwaysRetiredHasNoPassword(l: Login): bool = l.retired == not(l.password)
pure def stepOtherFactorsUnchanged(before: Login, after: Login): bool =
  before.code == after.code and before.keychain == after.keychain
pure def stepReactivationChangesRevision(before: Login, after: Login): bool =
  not(before.retired and after.password) or after.revision > before.revision
```
