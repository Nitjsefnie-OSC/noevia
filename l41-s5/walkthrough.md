# S5 walkthrough — Add provider (head 8d0a6f9c125051372a75db66bfe11bd479507bd8)

Synthetic account (`qa-v2`), local stub server, 1280x720-class window. No selectors used by the person; each goal stated in plain words.

| Goal | Path taken | Clicks after opening Providers | Verdict |
|---|---|---|---|
| "I want to use my Gemini account." | Add provider → Gemini tile → Continue → **Sign in to Gemini** → the sign-in sheet for the Google account opens. | 4 (Add provider, tile, Continue, Sign in) | OK, no hunting |
| "I run Ollama on my own machine." | Add provider → Ollama tile → Continue → address/model form → Connect this service. | 4 + typing | OK |
| "I have an API key for a service not listed." | Add provider → Another service → Continue → Configure → Connect. | 4 + typing | OK |
| "I already signed in to Claude." | Claude tile → Continue → button says **Open Claude** and goes to the account page, no second login. | 3 | OK |
| "Go back / change my mind." | Back returns to the previous step; Cancel returns to the list (covered by the tests). | 1 | OK |

Checks: nothing is more than 2 menus deep; no core action needed more than 2 clicks of hunting. No ux-blocker found. Steps are labelled "1. Provider / 2. Identity / 3. Configuration"; keyboard cursor follows each step.
