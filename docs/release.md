# Release checklist

Run this in the standalone Merge Lab repository. Release the reviewed source tree only. The repository must not share history with a private application.

1. Verify the repository owner, project name, release version and public visibility decision. Confirm the release rights to source, sample data, screenshots and fonts. Review LICENSE, NOTICE, THIRD_PARTY.md and the locked crate graph.
2. Check that the working tree contains only intended source files. Exclude secrets, logs, uploads, real Word files, rendered documents, local credentials and build caches. Inspect the **entire** history of any public remote before publishing.
3. Run `cargo verify` and `cargo deny --locked check`. Read all warnings. Check the bundled font digests. Run the [validation walkthrough](validation.md) in the playground.
4. From an empty directory, extract the source archive and run both README quick starts. Compare the example's visible names and signed areas across builds. Check the manifest hashes against the exact unzipped files.
5. Build the API-only Docker target. Verify refusal without credentials on a non-loopback bind. Test the authenticated API from another process and check shutdown.
6. Verify the final tagged tree matches the reviewed archive. Include a SHA-256 checksum with each release artifact. For binaries and images ship LICENSE, NOTICE, the font license, and the notices from `cargo notices` with the artifact.
7. When authorized, create the public repository, enable private vulnerability reporting, require CI on the default branch and publish the reviewed revision. Avoid unreviewed workflow changes. The CI workflow never uploads code, creates releases or pushes images.

The Cargo packages have `publish = false`. The release unit is a Git repository. Publishing crates individually requires a separate decision on names, resource paths and crate boundaries.

## Source archive

After an approved commit, generate a snapshot from Git's tracked tree.

```sh
git archive --format=zip --prefix=merge-lab/ -o ../merge-lab.zip HEAD
shasum -a 256 ../merge-lab.zip > ../merge-lab.zip.sha256
```

Keep the archive outside the source tree. Test from that artifact before sharing it.
