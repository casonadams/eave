# Eave

Manage dotfiles in place with Git. Eave uses yadm's repository layout, paths,
and configuration keys, so you can use your existing yadm repository directly.

By default, Eave installs encryption patterns as Git exclusions before
forwarding Git commands. They do not untrack files already in Git, and Git can
override them with `git add -f` or a higher-priority `.gitignore` rule.
Git storage inside the working tree is also excluded so a bulk add does not
normally stage the repository's own files.

## Install

Install from crates.io with `cargo install --locked eave`, or check
[GitHub Releases](https://github.com/casonadams/eave/releases) for a prebuilt
archive for your platform. Build from a checkout with `cargo install --locked --path .`.

On Linux x86-64, [mise](https://mise.jdx.dev/) can install the prebuilt
0.1.0 release without compiling:

```sh
mise use -g github:casonadams/eave@0.1.0
```

Archives include the binary, Zsh plugin, and man page. Cargo only installs the
binary; it can print both assets:

```zsh
source <(eave completion zsh)  # after compinit or zload setup
eave man | man -l -
```

If you use zload, you can load `casonadams/eave` as a plugin instead of sourcing
the generated script. Install the binary separately.

## Use

```sh
eave init
eave add ~/.zshrc
eave commit -m 'Track Zsh configuration'
```

Set a remote with `eave remote add origin <url>` and push as you would with Git.
On a new machine, use `eave clone <url> --no-bootstrap` to check out missing
files without replacing existing files or running bootstrap.

## Switch from yadm

If you already use yadm 3 on this machine, install Eave and run:

```sh
yadm introspect repo
eave introspect repo
eave status
eave list -a
```

The first two commands should print the same repository path, normally
`~/.local/share/yadm/repo.git`. If you use path overrides such as
`--yadm-repo` or `--yadm-data`, pass the same flags to Eave.

Once the paths match, use `eave` in place of `yadm`. Your history, staged
changes, remotes, and files stay where they are. Don't run `eave init` or
`eave clone` for an existing local setup. For a pre-yadm-3 layout, back up
your dotfiles repository and run `yadm upgrade` before switching.
