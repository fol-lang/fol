# Packages and Versions

A package names its direct dependencies in `build.fol`, and each of them names
its own. This page is about how FOL makes one graph out of that: which version
of a git package everybody gets, how a root package can change the choice, and
what `fol.lock` keeps.

## Version requirements

The `version` of a git dependency is either one place in the repository or a
requirement that several versions can satisfy:

| `version` | Accepts |
| --- | --- |
| `^1.2.3` | `1.2.3` up to, but not including, `2.0.0` |
| `^0.2.3` | `0.2.3` up to, but not including, `0.3.0` |
| `^0.0.3` | only `0.0.3` |
| `~1.2.3` | `1.2.3` up to, but not including, `1.3.0` |
| `>=1.2.3` | `1.2.3` and everything after it |
| `=1.2.3` | only `1.2.3` |
| `tag:<name>` | the commit of that tag |
| `branch:<name>` | the last commit of that branch when it was fetched |
| `commit:<sha>` | that commit |
| none | the last commit of the default branch when it was fetched |

A requirement always has three numbers. `semver:^1.2.3` means the same as
`^1.2.3`.

```fol
build.add_dep({
    alias = "colr",
    source = "git",
    target = "git+https://github.com/fol-libs/libcolr.git",
    version = "^0.1.2",
});
```

The versions of a repository are its tags of the form `v1.2.3` or `1.2.3`.
Other tags, such as `v1.2.3-rc1`, are not versions.

### Which version is chosen

Versions that can replace each other form a group: `1.x` is one, `2.x` another,
and before `1.0.0` each `0.y` is a group of its own. Within a group, everybody
who depends on the package gets the same version: the lowest one that satisfies
all of them. With `^0.1.0` in one package and `^0.1.2` in another, both get
`0.1.2`, even when `0.1.9` exists. A new release therefore never changes a build
by itself; [`fol pack update`](#updating) does.

`>=` has no upper end. It joins a group that is in use anyway if one fits, and
the lowest such group if there are several.

The order of the declarations never matters. When nothing satisfies everybody,
the error says who asks for what:

```text
no version of 'git+https://github.com/fol-libs/libcolr.git' satisfies '^1.5.0'
(asked by 'app') and '~1.0.0' (asked by 'libftui' v0.2.0); it has v1.5.0, v1.0.0
```

An exact place (`tag:`, `branch:`, `commit:`) takes no part in this. It is used
as it is, next to whatever version others get.

### Two versions side by side

Versions of different groups can be in one program. `libftui` can use
`libcolr` `0.1.x` while the program uses `0.2.x`, and each gets the code that it
asked for. Their types are different types, though: a `colr::Style` of one is
not a `colr::Style` of the other. `fol pack fetch` names such splits:

```text
warning: dependency split (libcolr split: app -> v0.2.0, libftui -> v0.1.0)
```

Dependents that agree on a version share one package and its types, whatever
alias each of them uses.

## Changing a choice from the root package

Two entries in the `build.fol` of a workspace member change the packages below
it. The same entries in a dependency have no effect on those who use it, and a
fetch says so.

### `follows`

`follows` makes a dependency of a dependency the same as one of your own. Below
`ftui`, everything that is called `colr` becomes the `colr` of this package:

```fol
build.add_dep({
    alias = "colr",
    source = "git",
    target = "git+https://github.com/fol-libs/libcolr.git",
    version = "^0.2.0",
});

build.add_dep({
    alias = "ftui",
    source = "git",
    target = "git+https://github.com/fol-libs/libftui.git",
    version = "^0.2.0",
    follows = { colr = "colr" },
});
```

The name on the left is the alias that is used below, the text on the right is
an alias in this file. Packages that are not below `ftui` keep their own choice.

### `build.override_dep({...})`

`build.override_dep` replaces a package wherever the graph asks for it:

```fol
build.override_dep({
    match_target = "git+https://github.com/fol-libs/libcolr.git",
    source = "git",
    target = "git+https://github.com/me/libcolr.git",
    version = "tag:v0.2.0-fixed",
});
```

`match_target` is the `target` to replace. For a repository its spelling does
not matter: `https`, `ssh` and a missing `.git` all mean the same one. `source`,
`target`, `version` and `hash` mean what they mean in `build.add_dep`, and a
relative `loc` target starts at the package with the override. A replacement is
not replaced again.

A `follows` name or an override that matches nothing gets a warning.

## Working on several packages at once

To build with a checkout of a dependency, map its address to a directory in
`fol.work.local.yaml`, next to `build.fol` or `fol.work.yaml`:

```yaml
overrides:
  git+https://github.com/fol-libs/libcolr.git: ../libcolr
```

The next build uses the directory, and edits in it count at once. Without the
entry, the next build uses the pinned revision again. Keep the file out of
version control. `fol.work.yaml` takes the same `overrides:`, for a repository
that has its packages side by side; the local file wins.

These overrides are for work in progress. They never change `fol.lock`, and
`--locked` ignores them. If the checkout itself needs a package that is not in
`fol.lock`, the build asks for a `fol pack fetch`, which keeps the extra
packages apart from the lockfile. A checkout can also stand in for a version
that has no tag yet; `fol.lock` then has no pin for it, and the fetch says so.

## The lockfile

`fol pack fetch` writes the chosen revisions to `fol.lock`. Commit it.

```text
version: 2
- package: libcolr
  repository: git+https://github.com/fol-libs/libcolr.git
  revision: f49abfa1038f0f5a3a2e09b9b3dd533182551006
  tag: v0.1.2
  wants: ^0.1.0
  wants: ^0.1.2
```

There is one entry for each package at each revision, with every request that
it answers. The file has no paths of the machine in it.

A later fetch keeps the pinned revisions and asks no repository for them. It
looks for another version only when a requirement has no answer or its pinned
version no longer satisfies everybody.

`fol code build`, `run`, `test` and `check` download nothing without
`--locked`. They use the pinned revisions, and when `build.fol` asks for
something that `fol.lock` does not pin, they stop and name it. In a project that
was never fetched, the import of a git package is the error.

| Command | Repositories | `fol.lock` |
| --- | --- | --- |
| `fol pack fetch` | only for what is not pinned | written |
| `fol pack fetch --refresh` | all of them; branches and tags move, versions stay | written |
| `fol pack fetch --offline` | none | written |
| `fol pack fetch --locked` | only for what is pinned and not on this machine | must fit exactly |
| `fol code build --locked` | the same | must fit exactly |
| `fol pack update` | all of them; versions move to the newest | written |

When a tag points to another commit than the pinned one, a fetch says so and
keeps the pinned commit.

A lockfile of an older FOL is written again by the next fetch, which chooses
every version anew. A lockfile of a newer FOL is an error that asks for a newer
toolchain.

### Updating

`fol pack update` moves every requirement to the newest version that it accepts
and every branch to its last commit, and lists what changed. With names it
updates only those packages; a name is the package's own or your alias for it:

```text
fol pack update
fol pack update libcolr ftui
```

An update never leaves the requirement: `^0.1.0` stays below `0.2.0`. To go
further, change `build.fol`.

## Packages and the version of FOL

A package is compiled by the FOL of the project that uses it.
`build.require_fol({ minimum = "0.11" })` names the oldest FOL that the package
works with, and an older one stops with an error that says so. See
[Which versions a project needs](../025_toolchain/_index.md#which-versions-a-project-needs).

`fol pack update` stops in the same way when the newest version of a package needs
a newer FOL. It then leaves `fol.lock` as it was.

## Where packages are on disk

`.fol/pkg` is made by the tools and can be deleted at any time.

- `.fol/pkg/<alias>` leads to the direct dependencies of the workspace members.
  In a workspace where two members mean different packages by one alias, that
  alias is left out.
- `.fol/pkg/.packages` has one directory for each fetched package.
- `.fol/pkg/.links` says which package each dependency of each package stands
  for. Builds and the editor read it.

A fetched package can have local dependencies inside its own repository. One
that leads out of the repository is refused.
