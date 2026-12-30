# fastgate-resources

Holds the receipts of the services that a run starts, such as a database for its tests. A receipt says who owns the service and how it is released. The queue keeps each receipt, and what it charges for it, until the service and its private storage are both proved gone.

`Owner` names the home, the engine, the run and the number of a request. `Entry` is one receipt and `Phase` how far it has come. `Entry::encode` and `Entry::decode` turn it into the key that the queue stores and back. A caller implements `Journal`, which changes one reservation in a single step and only if its previous value is still there.

The crate starts and stops nothing itself. It uses only the base crate and libraries. The unit tests are in `src/receipt/tests.rs` (`cargo test -p fastgate-resources`).
