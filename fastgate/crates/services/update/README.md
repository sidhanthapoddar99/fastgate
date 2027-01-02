# fastgate-update

Finds a newer fastgate release and puts it in the place of the program installed. `Source` says where the releases are: GitHub for a release build, or the folder or address in `FASTGATE_RELEASES`. A development build has no source of its own, so it never asks the network by itself.

`install` downloads with `curl`, checks the file against the release's SHA256SUMS and starts the new program once. Only then does it take the old one's place, so an error leaves the program as it was. `placed` finds the program to replace. `Manager` recognises a fastgate that a tool manager such as mise installed, which `fastgate update` leaves alone.

`Look` searches beside other work and nobody waits for it. `Checked` keeps in the home when fastgate last looked and what it found. `Installed` keeps the newest fastgate that has run with the home and where its program is, so a run of an older one can name it.

The store supplies the home, and failures use the shared diagnostics. The unit tests (`cargo test -p fastgate-update`) take releases from a folder or a server on this machine, so none asks the network.
