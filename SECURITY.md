# Security

Please report a security problem in private, not in a public issue: open the repository's [Security tab](https://github.com/sidhanthapoddar99/fastgate/security) and choose **Report a vulnerability**.

Say what can happen, how to make it happen, and the output of `fastgate --version`. Fixes go into the newest release.

fastgate runs the commands in a project's `.fastgate/` folder with your rights, as `make` or `cargo test` do. So run it only in projects you trust. That is how it works and not a vulnerability.
