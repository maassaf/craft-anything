# Setup adds no Craft Anything server to Hermes when Craft runs Hermes over ACP

What changed: when a Hermes AI in Craft has ACP on (`acp = true`), `craft-anything-cli setup --client hermes` adds no `craft-anything` server to the Hermes profile and removes the one an older setup added. When a one-shot Hermes AI uses the same Hermes profile, setup keeps the server, because that AI needs it, and warns about the clash. `doctor` no longer asks for that server, and warns when it is there.
Why: over ACP, Craft gives Hermes its own server in each session. The static server did not connect in those sessions, and the model called it first and lost time.
How to change it back: turn ACP off for the Hermes AI (remove `acp = true`), then run `craft-anything-cli setup --client hermes` again, or add the server to the Hermes profile by hand.
