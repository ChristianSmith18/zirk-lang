## Decisions

- **In the manifest.** The address is known only after the program starts, and nobody answers then in production. The manifest is what is approved there.
- **A word before the origin.** No origin has a space, so a connection cannot ask for that form, and an approval of the plain origin never becomes wider.
- **Only networks that somebody manages.** Private, shared, unique local and loopback addresses. Link-local, multicast, documentation and translated addresses stay refused.
- **Only for a name.** An origin with an address already says where it leads.
- **`--allow-all`.** It includes the private networks that the manifest names and no other, because a name that changes its address is an attack that the person did not see. It also includes what a package names, which nobody is asked about in that mode; the package could already reach the same addresses by writing them.
- **Earlier versions.** A Zirk from before this change refuses every network approval of a requester that has one of these, and asks again. It never grants more.
