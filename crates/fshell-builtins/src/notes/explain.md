With no argument it describes the most recent error, with its source. A code is described by its metadata — its description, related codes and documentation link — and, when the session last failed with that code, the occurrence itself; `--list` emits one complete record per live code. A retired code explains why it was retired and names its replacement, if any; an unknown one is an invalid argument.

`fsh --explain CODE` answers the same question without starting a shell: it reads no configuration, sources nothing and never runs a script, so it is safe in an editor or CI job.
