## Context

`zirk run` keeps what a person approves in the security directory of the user, signed. A compiled program has nowhere to keep it: it asks at each start, and where nobody can answer, as in a container, it is denied.

An approval of a project is for its whole dependency graph. When one package changes, every approval of the project is lost.

## Decisions

**A hash for each part.** The application and each package are parts. The hash of a part covers its manifest and its `.zrk` sources: the same one that `zirk.lock` keeps for a package. The compiler puts in the program a list with each part (name, version, hash), the resources that the manifests name, and the capabilities that name none. On a server only these hashes count, because a Linux build of the same sources is another file than the one that was approved.

**What is asked again**

| What changed | `zirk run`, `zirk watch` | A compiled program |
| --- | --- | --- |
| Nothing | nothing | nothing |
| A new resource | only that one | only that one |
| The code of a package | the approvals of that package | the approvals of that package |
| The code of the application | nothing | the approvals of the application |
| The record, by hand | the signature fails: nothing is approved | the same |

**On the computer of the person.** `zirk permissions approve build/app` reads the list from the file, without running it, shows what changed since the last approval, and asks once, only in a terminal. The record is signed, in the same directory, for that path and that exact file: it has the hash of the executable and the one of each part, and the start compares the hash of the real file. When `zirk build` writes the program again and neither the parts nor the list changed, `zirk build` itself notes the new file in the record, so nothing is asked; that is said by Zirk and not by the program. If a part changed, the hashes show which one. A program that starts directly reads it. `inspect` and `revoke` accept the program too. A relative path is the one from the directory of the approval.

**On a server.** A program that starts directly also reads `/etc/zirk/permissions`, which `zirk permissions export build/app` writes from an approval that is still current. `export` names every capability without a resource, because it cannot be approved before it is used. The file has no signature, because the key never leaves the computer of the person. It counts only if the file and each directory to it belong to root, are not links, and nobody else can write them. If not, it is ignored, everything is denied without asking, and the log says why. A relative path is the one from the directory where the program starts.

**A part that does not match** on a server loses its permissions, and the log names it. The other parts keep theirs.

**Yes to everything.** `zirk run <project> --allow-all`, or `ZIRK_ALLOW_ALL=1` for a compiled program. It lasts for that process, is saved nowhere, and the start writes one line that says so. The variable leaves the environment before any code of the program runs, so a child process does not inherit it. What is never approved stays closed: the security directory, `/etc/zirk`, and the addresses that the network policy refuses.

## Security

- The hash protects from a change that nobody reviewed. It does not protect from a false program that lies about its hash: a program that is not from Zirk does not ask for permission at all. That belongs to who controls the image.
- The list is found in the file by a mark. A file with two marks is refused, so a text of a package cannot show another list. What counts at the start is the comparison of each resource and each hash, not what the command displayed.
- A program that runs as root could write `/etc/zirk`. The runtime refuses it, as it refuses the security directory. The handbook says to run as another user.
- `HOME` decides which security directory is read. Who can change the environment of a program can also set `ZIRK_ALLOW_ALL`.

## Found while writing it

- An artifact (`.zpkg`) says itself which sources it has, so the hash of its part also has the one of the artifact.
- The hash of the application covers each file that the build read and that no package covers, also one outside the project. A file that both could call theirs counts for both.
- The file of a server is for one program. Without that, a package approved in one program would be approved in any other with the same version of it.
- The links in a path of that file are followed once, and each has to belong to root. The path that was checked is the one that is allowed.
- `zirk run` keeps one approval for the whole graph. Keeping it by part is left for later.

## Open

- **Secrets for a package.** A secret that the application names is not shared with its packages, so a framework that reads `DATABASE_URL` cannot have it before the start. Recommended: the application says it by name, `secrets.read: "DATABASE_URL" for zirkles;`, and the question shows it.
- **A directory of files.** A resource is one exact file, so a program that stores uploads, each with another name, cannot be approved before. It needs to name a directory where it may write, without `..`, without links that leave it, and without reading or deleting. To be designed apart.
