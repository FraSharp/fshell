The POSIX frontend reads the same alias table: `alias name=value` there defines the alias for both engines, and each substitutes it at command words in its own syntax (see `docs/POSIX-COMPATIBILITY.md` for when a definition takes effect).

A command-position alias also expands in the line editor when you type the space after it, so you can see the real command before running it (see `expand_aliases` to turn it off). A structured value arrives at the expansion as its text.
