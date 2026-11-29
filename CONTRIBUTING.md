# Asqueel port rule

For each functional change to the Rust ORM, start from the Asqueel Python checkout. Find the entry point, the called functions, the sequence of the steps, the state that the phases share and the point where the driver acts. Port those decisions to Rust, with the default values, the errors and the time when each error occurs.

Use the Python tests to build the oracle. For queries, compare the named SQL plan, the parameters and the sorted rows on the real database. If an adapter changes the parameters or the placeholders, also check that step. PostgreSQL is the main target. Also run the comparison on SQLite when both support the behavior.

Equal output proves only the case that ran. To declare an algorithm ported, also give the correspondence between the functions and the structures of the two sources. Record the missing branches and the adaptations that Rust or the driver needs. The reference for the work already examined is the [parity audit](docs/parity-audit.md).
