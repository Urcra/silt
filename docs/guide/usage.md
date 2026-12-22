# Usage and cost

Silt counts the tokens every agent used, from the sessions it records, and estimates what they would cost at each model's API rates. It counts them the same way for every agent, so you can see where your usage went across agents, projects, models and days, whichever agents you run.

## Where it shows
- **Settings › Usage**, in the app and the hosted app:
  - **Cost:** estimated API cost over time, with what caching saved;
  - **Tokens:** uncached input, cache reads and their hit rate, cache writes, output and reasoning;
  - **Limits:** your plans' limits, as the composer's plan usage shows them.
  Each breaks down by model, project, agent, thread, day or hour, filtered by period, project, agent and whether subagents count.
- **A thread's Details,** its turns and its merge requests show what that work used.
- **In a terminal,** `silt usage` shows the same, `silt show` a thread's:

  ```sh
  silt usage --days 30 --by agents
  silt usage --project silt --agent claude-code --json
  ```

## What the numbers mean
- **It's an estimate at API prices,** not what you pay. On a subscription, such as Claude's or ChatGPT's, the cost says what the same tokens would cost through the API, which is useful to compare agents and models; your bill is your plan's.
- **Rates are bundled.** Silt carries a snapshot of each model's API rates and asks nobody for them, so usage works offline. A model it doesn't know is shown unpriced: give it a rate, or name the known model it's priced as, in Settings › Usage. Those are kept in `usage_prices.json` in Silt's data folder.
- **Local models cost nothing,** and are marked `local`.
- **Everything recorded counts,** imported sessions too, as soon as Silt has read them. Usage syncs with the threads, so the server shows each person what they may see.
- **Older turns are read again from the agent's own log.** Silt used to record a turn of an agent run from the app with less than it took: without its cache, its model or its subagents. When Silt starts, it reads such turns again from the agent's own log, for Claude Code, Codex, GitHub Copilot and Antigravity. This happens only on the machine that ran the agent and still has its log, and only that machine's usage changes. Claude Code deletes logs older than its `cleanupPeriodDays` setting (30 days unless you change it), and a turn whose log is gone keeps what was recorded. Gemini CLI, OpenCode, Qudiks and Silt's local agent keep their turns as recorded. A thread's turns still show what was recorded, while Settings › Usage, `silt usage` and the thread's totals show what the log says.
