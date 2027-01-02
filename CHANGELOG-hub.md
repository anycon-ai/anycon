# Hub changelog

Changes to the Anycon hub and the web app it serves. The two are released together and share a version: `<year>.<month>.<n>`, where `n` counts that month's releases from 0. The version can't be compared with the version of `anycon` on your nodes. Each release's notes say which versions of `anycon` it works with, and a release that needs a database migration, a configuration change or newer nodes says so first.

The daemon, CLI and SDK have [their own changelog](CHANGELOG.md). Up to 0.6.8 the hub was released together with them, so its earlier changes are listed there.

## [Unreleased]

### Changed

- Sessions in the sidebar now line up with their project's name, which leaves a little more room for titles.
- When the sidebar shows the model and branch and lists sessions from more than one agent, a small agent icon appears before the model name.

## [2027.1.0] - 2027-01-02

### Changed

- The hub now has its own version instead of sharing one with `anycon`. The `0.6` image tag stays at 0.6.8 and there are no more `<major>.<minor>` tags. If your deployment follows `0.6`, switch to `latest` or to an exact version.
- This version works with `anycon` 0.5.1 or later on your nodes. Nodes on 0.5.0 or earlier can't be paired with the web app. This is not new: it has been the case since hub 0.5.1.
- In the sidebar, the list icon shows all sessions and the pulse icon shows active sessions. Active folds sessions from recurring to-dos into history unless you’re viewing them or they need approval.
- The sidebar now shows project names without initials and hides agent icons when model and branch details are visible. Starting, running and background sessions pulse the title color in place of a leading dot. With reduced motion or forced colors, a dotted underline marks those sessions.

[Unreleased]: https://github.com/anycon-ai/anycon/compare/hub-v2027.1.0...HEAD
[2027.1.0]: https://github.com/anycon-ai/anycon/releases/tag/hub-v2027.1.0
