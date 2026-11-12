# RachiOS security

## Reporting a vulnerability
Please do not open a public issue. Use private vulnerability reporting on the project's GitHub repository; a project email address will follow once the domain is registered.

Include the component and version, steps to reproduce, and an impact assessment. Do not attach real secrets or personal data.

## Timelines
- Acknowledgement of receipt: within 3 working days.
- Assessment and plan: within 10 working days.
- Fixes for critical vulnerabilities are prioritised and ship through the `rachi-testing` channel, then through the full release gate.

## Scope
Packages in the `rachi` repository, the ISO, the `rachi*` tools, polkit rules, the installer, and the build and signing infrastructure. Vulnerabilities in Arch packages belong upstream with Arch.

## Signing
Packages and the ISO are signed with a key from `rachi-keyring`; verify the SHA256 and the signature before installing.
