# Task walkthrough

Layout and contrast checks can all pass while a person cannot find the thing they came for. Here a model plays that person: it gets a goal in plain
English, sees only what is on screen (what can be clicked, the visible text and a screenshot), and acts only by clicking, typing and scrolling.
No selectors, no test ids, no addresses past the home page. Synthetic data and a synthetic account only.

## Run one goal

Build the web app first (`npm run build` in `web/`). Needs Playwright with a Chromium build (`PLAYWRIGHT_MODULE` and `QA_CHROME_PATH` if they are not
found by default).

```sh
node qa/cu/cu.cjs goals
node qa/cu/cu.cjs start --run /path/to/run --goal thinking-level        # add --size 390x844 for a phone
node qa/cu/cu.cjs click 3 --run /path/to/run --why "Chat looks like where a message goes"
node qa/cu/cu.cjs done success --run /path/to/run --why "the level now reads Low"
```

Every command prints what is now on screen and the path of a screenshot. `start` runs a test server and a browser for that one goal; the other
commands only pass files through the run folder. The run folder ends with `steps.jsonl` (what was done, why, and what changed), a screenshot per step
and `result.json`.

Give the model driving it the goal and these commands, and nothing about how the app is built. Someone who wrote the screen is not a fair walker.

## Scoring

`result.json` has the outcome, clicks, dead ends (a click that changed nothing), backtracks, scrolls and how many layers were open at the deepest point.
Read the path and the reasons too: a run can succeed after a long hunt.

**UX blocker**, any of:
- a core action two or more submenus deep;
- split across places a person would not connect;
- a dead end, or no way to do it;
- more than two clicks of hunting.

File it as an issue with the `ux-blocker` label and the path taken. It is not waived because layout or contrast checks passed.

## When to run it

Every web UI change runs the goals it touches as one round of its polish loop (see "UI gates" in `AGENTS.md`). A change that moves or adds a core
action adds or updates a goal in `goals.json`. `env` there switches on what the test server needs for the goal.
