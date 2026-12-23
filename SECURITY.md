# Security policy

Merge Lab is a pre-release document processor. Use trusted files in a local or isolated environment. The current development branch is the supported target for reports.

## Report privately

Use the repository's **Security → Report a vulnerability** option when available. If private reporting is unavailable, open an issue asking the maintainer to establish a private channel. Leave technical details and documents out of the public issue.

Include the version or commit, operating system, affected command or route, impact and a minimal **synthetic** reproduction. Remove document contents, original filenames, identifiers, certificates, tokens and host paths from logs. Do not upload real signed records.

## Operating assumptions

- Keep the local playground on loopback. It is an unauthenticated development tool.
- Deploy the runtime behind authenticated, private ingress. A shared bearer token is not a multi-tenant authorization system.
- A DOCX is a complex archive. Input checks reduce risk. Treat parsing as untrusted computation. Limit resources, restrict egress, use a non-root container with a read-only filesystem and isolate customers.
- The HTTP process can retain the most recently compiled template per worker in memory. The application does not persist jobs or log request bodies. Configure crash collection and gateway logging accordingly.
- Inspect the resulting files and all warnings. The service cannot certify legal text, validate a person's identity or guarantee pixel parity with Word. Roles and positions carry no signing authority.
- Input validation is a rejection policy. It does not sanitize an arbitrary Word package for downstream distribution. Use a reviewed master without metadata or embedded content you would not want recipients to receive.

See [operations](docs/operations.md) for limits and deployment instructions.
