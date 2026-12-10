# Flatpak and Flathub

Datrix is not on Flathub yet. The app side is prepared; the rest needs decisions and work by the maintainer.
Flathub's rules: <https://docs.flathub.org/docs/for-app-authors/requirements> (read on 2026-12-10, they change).

## Ready

- App id `io.github.oabdallat.Datrix`. On Linux the window takes its id from `FLATPAK_ID`, so the icon and window
  grouping work inside the sandbox as well as from the `.deb` and `.rpm`.
- AppStream metadata: `packaging/linux/io.github.oabdallat.Datrix.metainfo.xml`. The `.deb` and `.rpm` install it too.
- Icons (SVG and PNG) and `packaging/linux/datrix.desktop`.
- File dialogs go through the XDG portal.

## Blockers

1. **The source must be public.** Flathub builds source-available apps from source, and an `io.github.<user>.<repo>` id
   needs that repository to be reachable. `oabdallat/Datrix` is private.
2. **Write the manifest by hand.** Flathub rejects manifests with AI-generated or AI-assisted content, and AI tools may
   not open the submission or write its text. AI-generated code in the app itself must be disclosed.
3. **Ask the reviewers about the driver plugins.** Datrix downloads signed native executables and a Java runtime at run
   time. The documents above neither allow nor forbid it.

## What the manifest has to solve

- The runtime must be the newest `org.freedesktop.Platform` at submission.
- The build has no network: every crate must be listed as a source.
- Files must be named after the app id: the `.desktop` file, its `Icon=`, the icons, and the metadata's `<launchable>`
  and `<icon>`.
- Access the app needs: network, Wayland with X11 fallback, GPU, and `org.freedesktop.secrets` for passwords.
- SSH tunnels run the `ssh` program and use the user's agent, keys and `~/.ssh/config`.
- SQLite writes its journal next to the database. A file opened through the portal may not allow that, so test editing one.
- ODBC drivers installed on the host are not visible inside the sandbox.
