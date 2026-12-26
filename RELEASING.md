# Releasing KayCue

`.github/workflows/release.yml` builds the packages, installs each one in an empty directory, and publishes one or all of them. PyPI, RubyGems, NuGet, and npm trust this workflow directly, so it needs no passwords for them. Only Maven Central needs secrets.

## Set up once

1. **GitHub:** In the repository, open **Settings → Environments** and create the environment `release`. Do this first, because GitHub otherwise creates it without protection.
   - Under **Required reviewers**, add yourself, and leave **Prevent self-review** off.
   - Under **Deployment branches and tags**, allow only the branch `main`.
2. **PyPI, RubyGems, and NuGet:** Add a trusted publisher. For PyPI and RubyGems, use the page for *pending* publishers, because the package does not exist yet.

   | Field | Value |
   |---|---|
   | Package or project name (not on NuGet) | `kaycue` |
   | Repository owner | `ndavrs` |
   | Repository | `KayCue` |
   | Workflow file | `release.yml` |
   | Environment | `release` |

   - PyPI: **Your account → Publishing**.
   - RubyGems: the **Pending Trusted Publishers** page of your profile. It also shows an owner ID. In the GitHub repository, open **Settings → Secrets and variables → Actions → Variables**, and save the ID as `RUBYGEMS_OWNER_ID`.
   - NuGet: **your username → Trusted Publishing**.
3. **npm:** npm needs a first version before it trusts a workflow. Publish it by hand, as described below. Then open the settings of the package on npmjs.com, and add a trusted publisher with the same values. Allow `npm publish` there. npm removes this setting if nothing is published with it within two days, so add it shortly before the second release.

4. **Packagist:** Release `php` once. Then open <https://packagist.org/packages/submit>, and submit `https://github.com/ndavrs/KayCue`. If you sign in to Packagist with GitHub, it can update the package after each release. Otherwise, it looks for new versions only from time to time.
5. **Maven Central:**
   - On <https://central.sonatype.com>, check under **Namespaces** that `io.github.ndavrs` is verified, and create a user token in your account settings.
   - Create a signing key on your own computer with [GnuPG](https://gnupg.org), and choose a passphrase. The name and email address become public, and cannot be removed later.

     ```bash
     gpg --quick-generate-key "NAME <EMAIL>" rsa4096 sign 5y
     ```

     ```bash
     gpg --keyserver keyserver.ubuntu.com --send-keys FINGERPRINT
     ```

     ```bash
     gpg --armor --export-secret-keys --output private-key.asc FINGERPRINT
     ```

   - In the settings of the GitHub environment `release`, add these **environment secrets**. Then delete `private-key.asc`, and keep a safe copy of the key and its passphrase.

     | Secret | Value |
     |---|---|
     | `MAVEN_CENTRAL_USERNAME` | The username of the token, which is not your account name |
     | `MAVEN_CENTRAL_PASSWORD` | The password of the token |
     | `MAVEN_GPG_KEY` | The whole content of `private-key.asc` |
     | `MAVEN_GPG_PASSPHRASE` | The passphrase of the key |

6. **crates.io:** It also needs a first version before it trusts a workflow. Sign in to <https://crates.io> with GitHub, verify your email address, and create an API token with the scope `publish-new`. In a clean checkout of `main`, run:

   ```bash
   cargo login
   ```

   ```bash
   cargo publish --locked -p kaycue
   ```

   Then delete the token, and run `cargo logout`. In the settings of the crate, add a trusted publisher with the same values as above.

## Release

1. For a new version, change the version in `Cargo.toml`, in every package, and in the install instructions. Describe the changes in `CHANGELOG.md`, above all those that break existing code. The workflow stops if the versions differ. Then merge the change.
2. Wait until CI has passed on `main`. The workflow refuses to publish otherwise. It makes one exception: GitHub sometimes cancels a macOS job because no machine is free. The workflow then shows a warning and continues, so run the cancelled job again later.
3. Open **Actions → Release → Run workflow**, choose what to publish, and approve it when GitHub asks. With `all`, one approval can cover every package.

A published version cannot be replaced, and its number cannot be used again. If one package fails during a release of `all`, fix the cause and publish only that package again. If the fix changes the code, use a new version for all of them.

Go and PHP are published as Git tags: `packages/go/v0.1.0` contains the repository and the built files, and `v0.1.0` contains only the PHP package. Never move or delete these tags.

### The first npm version

1. Run the workflow with `nothing`, and download `packages` from the page of that run.
2. Unpack it, and run these commands in its `npm` directory:

   ```bash
   npm login
   ```

   ```bash
   npm publish ./kaycue-0.1.0.tgz
   ```
