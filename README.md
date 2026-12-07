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

## Release setup

Release Please opens release PRs from Conventional Commits on `main`. Merging a
release PR triggers crates.io publication and builds the release archives and
`SHA256SUMS`. Version 0.1.0 was published manually and is the release baseline.

1. In **Settings > Actions > General**, allow GitHub Actions to create pull
   requests before running Release Please. If the first run failed because this
   setting was off, rerun **Release** after enabling it.
2. In **Settings > Pages**, select **GitHub Actions** as the source. Run
   **Deploy GitHub Pages** on `main` if the first attempt failed.
3. Before the next release, create the `crates-io` Actions environment and
   register `release.yml` and that environment under **Trusted Publishing**
   for `eave` on crates.io. Leave `CARGO_REGISTRY_TOKEN` unset to use OIDC.

The Pages workflow deploys `www/` separately on changes to the site or workflow.
