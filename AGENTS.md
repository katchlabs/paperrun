# Contributing rules for automated changes

- Read CONTRIBUTING.md and docs/validation.md before changing a public interface.
- Keep the service and browser application in Rust. HTML and CSS are static presentation assets. Generate WebAssembly bindings during the build.
- Keep the public project self-contained. Do not use a parent repository's dependencies, configuration, environment, fixtures, or private files.
- No co-author trailers in commits or pull requests. Never push, publish packages, or create a release unless the maintainer explicitly requests that action.
- No unsafe Rust. Keep file access, network access and process management outside the document engine.
- User-supplied packages and values are untrusted. Enforce parser, resource and output limits. Do not log input data, rendered contents, bearer tokens, or original filenames.
- Signing fields are logical roles tied to one PDF digest. Do not add signing credentials, delivery, or vendor-specific identities to the engine.
- Keep retryable errors beside their action. Do not use toasts for feedback.
- Prefer end-to-end tests that generate inspectable files. Document failure modes before writing isolated tests. A unit test must catch a concrete failure the end-to-end checks miss.
- Run cargo verify. For UI changes run the playground and exercise the real browser workflow. For new dependencies check licenses and advisories. State any check that could not run.
