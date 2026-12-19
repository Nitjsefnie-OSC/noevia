# agent-schedule

Pure schedule logic for the Agents page (L38 PR 6): the five-field cron rule, its next run and due slots in an IANA
time zone (daylight saving aware), the strict plain-language parser ("every weekday at 8") and the rule in words.
The server crate stores and fires schedules (`bins/noevia-server/src/agent_schedules.rs`).
