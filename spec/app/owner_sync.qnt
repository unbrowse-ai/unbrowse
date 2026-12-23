// Formal state-machine model for owner route sync (/unbrowse/owner/1).
//
// One owner's nodes (e.g., an always-on Steam Deck indexing node and a laptop node)
// exchange learned routes over libp2p for free (0 USDC, no marketplace listing required),
// authenticated mutually via each node's owner-signed wallet link and node-key peer proof.
module owner_sync {
  type Node = str
  type Owner = str
  type RouteId = str

  pure val NODES: Set[Node] = Set("deck", "laptop", "stranger")
  pure val OWNERS: Set[Owner] = Set("none", "alice", "bob")
  pure val ROUTES: Set[RouteId] = Set("r1", "r2", "r3")

  // Owner wallet linked to each node ("none" if unlinked), and whether locally sealed.
  var ownerOf: Node -> Owner
  var sealed: Node -> bool
  // Routes held by each node, and which ones stand (listed/owned/judged) locally.
  var routes: Node -> Set[RouteId]
  var standing: Node -> Set[RouteId]
  // Provenance: which owner each route on a node originally belonged to.
  var routeOrigin: RouteId -> Owner
  // Audit counters: fees charged (must always be 0) and cross-owner leaks (must always be 0).
  var totalFeesPaid: int
  var crossOwnerAccepted: bool

  pure def sameConfirmedOwner(
    o: Node -> Owner,
    s: Node -> bool,
    caller: Node,
    server: Node
  ): bool =
    caller != server
    and s.get(caller) and s.get(server)
    and o.get(caller) != "none"
    and o.get(caller) == o.get(server)

  action init = all {
    ownerOf' = Map("deck" -> "alice", "laptop" -> "alice", "stranger" -> "bob"),
    sealed' = Map("deck" -> true, "laptop" -> true, "stranger" -> true),
    routes' = Map("deck" -> Set("r1", "r2"), "laptop" -> Set("r2"), "stranger" -> Set("r3")),
    standing' = Map("deck" -> Set("r1"), "laptop" -> Set("r2"), "stranger" -> Set("r3")),
    routeOrigin' = Map("r1" -> "alice", "r2" -> "alice", "r3" -> "bob"),
    totalFeesPaid' = 0,
    crossOwnerAccepted' = false,
  }

  // A node pulls one route `r` from `server` over /unbrowse/owner/1.
  // Both ends verify the other's sealed owner link matches their own owner wallet.
  action syncRoute(caller: Node, server: Node, r: RouteId): bool = {
    val alreadyStanding = r.in(standing.get(caller))
    val nextRoutes = if (alreadyStanding) routes.get(caller) else routes.get(caller).union(Set(r))
    all {
      caller.in(NODES),
      server.in(NODES),
      r.in(routes.get(server)),
      // Mutual owner verification gate: refuses unless both are sealed under the same owner.
      sameConfirmedOwner(ownerOf, sealed, caller, server),
      // Standing local routes are never overwritten; new routes are added for free.
      routes' = routes.set(caller, nextRoutes),
      ownerOf' = ownerOf,
      sealed' = sealed,
      standing' = standing,
      routeOrigin' = routeOrigin,
      totalFeesPaid' = totalFeesPaid,
      crossOwnerAccepted' = (crossOwnerAccepted or (routeOrigin.get(r) != ownerOf.get(caller))),
    }
  }

  // An unlinked or different-owner node attempts to pull: always refused (no state change).
  action refusedPull(caller: Node, server: Node, r: RouteId): bool = all {
    caller.in(NODES),
    server.in(NODES),
    r.in(routes.get(server)),
    not(sameConfirmedOwner(ownerOf, sealed, caller, server)),
    routes' = routes,
    ownerOf' = ownerOf,
    sealed' = sealed,
    standing' = standing,
    routeOrigin' = routeOrigin,
    totalFeesPaid' = totalFeesPaid,
    crossOwnerAccepted' = crossOwnerAccepted,
  }

  // A node unlinks its owner wallet (drops seal and owner).
  action unlinkNode(n: Node): bool = all {
    n.in(NODES),
    ownerOf' = ownerOf.set(n, "none"),
    sealed' = sealed.set(n, false),
    routes' = routes,
    standing' = standing,
    routeOrigin' = routeOrigin,
    totalFeesPaid' = totalFeesPaid,
    crossOwnerAccepted' = crossOwnerAccepted,
  }

  action step = any {
    nondet c = oneOf(NODES)
    nondet s = oneOf(NODES)
    nondet r = oneOf(ROUTES)
    any {
      syncRoute(c, s, r),
      refusedPull(c, s, r),
    },
    nondet n = oneOf(NODES)
    unlinkNode(n),
  }

  // Invariant 1: No node ever accepts a route from a different owner.
  val noCrossOwnerLeak: bool = not(crossOwnerAccepted)

  // Invariant 2: Owner sync is always free (0 USDC).
  val zeroFee: bool = totalFeesPaid == 0

  // Invariant 3: Standing local routes are never lost or overwritten.
  val standingPreserved: bool =
    NODES.forall(n => standing.get(n).subseteq(routes.get(n)))

  // Invariant 4: Every route held by any node belongs to its own owner (when linked).
  val onlyOwnRoutes: bool =
    NODES.forall(n =>
      ownerOf.get(n) == "none" or routes.get(n).forall(r => routeOrigin.get(r) == ownerOf.get(n))
    )

  val safe: bool =
    noCrossOwnerLeak and zeroFee and standingPreserved and onlyOwnRoutes
}
