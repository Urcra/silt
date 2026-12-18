# Artifacts

An agent the web UI runs can make you an **artifact**: a page, a chart, a deck, a document or a sheet that opens beside the conversation and is kept in the thread. Because it lives in the thread's history, it hands off, forks and syncs with the thread: open it on another machine or in the hosted app, fork the thread and change it there, or rewind the thread and it rewinds too. [Working with an agent](working-with-agents.md#what-the-agent-shows-you) covers opening, commenting on and sharing one; this page covers what artifacts can be and do.

## Kinds

| Kind | What it is | How it's drawn |
|---|---|---|
| `html` | A page the agent writes | In a sandboxed frame that reaches nothing of Silt's |
| `svg`, `mermaid`, `markdown`, `image` | A picture, a diagram, a document | By Silt, with nothing in them running; pictures and diagrams zoom and pan |
| `video` | A screen recording, a demo | By Silt's player, played as it arrives; no size limit |
| `slides` | A deck: slides of HTML on a 16:9 or 4:3 stage, with notes | Silt's viewer: keys, a strip of slides, **Present** with the notes, the next slide and a timer, `#n` links to a slide, a comment on the slide shown, and a PDF on a computer with Node and Playwright |
| `canvas` | Boards of mockups at their real sizes | A surface you pan, zoom and pinch; **Fit all**, a board's name to zoom to it, or **Compare** on two boards to see them side by side |
| `data` | Stats, charts and tables, each naming the source its numbers came from | Silt's charts, in the design system's colours, each with a table view and a CSV download; every number links to its source |
| `doc` | Markdown you and the agent edit at the same time | **Read**, **Rich text** and **Edit**; everyone's edits merge |
| `sheet` | Grids with formulas you and the agent edit at the same time, up to 16 sheets | Double-click a cell to type; **Row above**, **Column left**, **Add a sheet** and a tab for each, formulas that read another sheet (`=SUM(Sheet2!B2:B9)`), and `.xlsx` with every sheet and its formulas |
| `whiteboard` | Notes, arrows, sketches, sections and images you arrange together | Drag to move, resize by a corner, double-click to rename; **Add a note**, **Add an image**, **Draw**, **Connect**, **Delete**, **Download as SVG** and **Download as PNG**; everyone viewing sees each other's cursor |

Decks, canvases and data pages are JSON that Silt checks against a schema before keeping a version, and the agent revises one with a small patch rather than resending it. Docs, sheets and whiteboards are edited in place: what you type and what the agent writes are both kept, and they're part of the thread like everything else. A doc's **Save version** keeps it as it stands, with a note; **Compare** shows any version against it now; and its download menu gives Markdown, HTML or a PDF, printed on a computer with Node and Playwright, or through the browser's print dialog in the hosted app. **Rich text** edits the prose as it reads; leaving a paragraph, heading or list writes it back, and code, diagrams, charts and tables stay as written. To comment on a doc's text, select it in **Edit** and press **Comment**: the comment stays on that text as people edit around it. Search finds a doc's or a sheet's words as they stand now, and a hit opens it.

## Versions

Each time the agent changes an artifact it makes a new version, which can say what changed; the version menu lists them. A page that saves itself (below) makes versions too, marked with whose they were. A doc's or a sheet's later versions are snapshots of it as it stood.

An HTML page can have files beside it, such as `data.json` or `css/site.css`, which it loads relative to itself, and later versions keep them unless the agent changes one. **Share › Download as one HTML file** carries them inside the file.

## What a page can do

An HTML page can ask for more than showing itself. It declares what it uses, and each capability works only where it's declared, served and, where it acts for you, allowed by you:

- **`db`:** data people share, such as a poll's votes or a checklist's tasks, kept in the thread under rules the page declares (who reads and who writes each path). The server checks every write by who made it.
- **`artifact`:** the page saves itself as the next version, for the person viewing it, such as a board that remembers its cards.
- **`user`:** who's viewing, as an id that's the same everywhere.
- **`downloads`:** a file the page made, saved once you confirm.
- **`comments`:** the page opens the artifact's comment composer, or, once you allow it, comments, replies and resolves as you.
- **`sample`:** the page asks Claude Code a question, with no tools and no session, once you allow it, and can show it images and offer it tools of the page's own, which run in the page. In the hosted app one of your computers answers; a device needs the **Ask an agent a page's question** permission for that.
- **`assets`:** files people add to the page, such as photos.
- **`files`:** the thread's own files and the turns that changed them, once you allow it, within the paths the page names and outside folders your workspace denies.
- **`dictation`** and **`tts`:** the page hears you through this machine's speech helper, and reads text aloud in your browser's voices.
- **`mcp`:** the page calls tools of MCP servers you set up for pages (below).
- **`room`:** moments and presence, such as cursors, between the people viewing the page now.

`localStorage` works in a page, kept for you and that artifact in your own browser, and a page keeps its state when a new version arrives while it's open.

When a page first asks for something that acts for you or reads what's yours, such as `sample`, `files`, `dictation` or `mcp`, Silt asks in a bar above the page, and remembers your answer for what that version declares. A later version that declares more, such as another connector's tools, asks again, and so does a new page that asks an agent, calls connectors or reads files.

A page can't fetch from other sites, but it can still send what it reads to one by opening it, so allow only pages you trust with what you let them read.

## Connectors for pages

The MCP servers pages may call are the ones you set up in **Settings › Plugins › MCP servers** ([Plugins](plugins.md#mcp-servers)). On a server's page, **Artifact pages** lets pages use it, and the **Pages** tick beside each tool says which; every tool is off until ticked. A tool the server marks as only reading may refresh on its own; any other tool asks you each time a page runs it. A server's token stays in this computer's keyring, the Keychain, Windows' Credential Manager or a Secret Service, and its headers can also come from environment variables you name. Either way no secret is kept in Silt's files. A computer with no keyring, as a server without a desktop, says so when you try.

## How artifacts look
Before making one, the agent reads Silt's design guidance and the design system that applies, so its pages work in light and dark, at a phone's width, and look like your project rather than a template.
- **Design systems.** A design system is a folder with a `README.md`, rules for the agent, and a `tokens.json` of colours for each theme, type, spacing and radii. It may also hold its components: a `components.css`, an example of each in `components/` and its guidelines beside it, so a mockup uses the real buttons, rows and cards rather than look-alikes; a cover; and its logos and icons in `assets/`. Silt gives an HTML artifact's page its tokens and components' CSS and follows your light or dark theme in it.
- **Which one applies.** The one the agent asks for, else the one the artifact's last version used, else the repository's default, else the workspace's. A repository keeps its own in `.silt/design-systems/<name>/` and names its default in `.silt/design-systems/default`. Your own go in `design-systems/` in Silt's data folder. Silt ships none of its own: its own look, Nous, is a system in Silt's repository like any project's.
- **When none applies,** the agent takes a mockup's look from your project's own stylesheets and components, and chooses a look from the subject for anything else. A default that names a system this machine doesn't have is passed over, and the agent is told so. Pick a workspace's default in Settings › Workspaces, under "New threads start with".
- **Per project.** A project's row in Settings › Projects can pick a design system for its artifacts on this machine, above the repository's default and the workspace's.
- **Settings › Design systems** lists every design system here: each project's own, each chat's, then yours, with a strip of its colours and what picks it as a default. Open one to see its page: its cover, its components drawn live at a desktop's or a phone's width in light and dark, with their markup and guidelines, its tokens with their values, its rules and its files.
- **Making one.** **New design system** asks for a name and what to build it from: a project's code, a website, a brand guide or screenshots you attach, or a description. Keep it in the project's repository, as part of the thread's changes, or as yours, synced to your devices. An agent builds it in a new thread, with Silt's design-system skill, and the thread's panel shows it as it's written. Asking an agent for one in a thread of your own works too: the panel shows what it writes once it loads the skill.
- **Made in a chat.** A chat's agent keeps a design system as yours, as it's often one for a project you haven't started yet. One a chat keeps in its own folder is listed under that chat, and **Keep as mine**, on its page or beside the chat, copies it to yours, so every project can use it and it syncs.
- **Changing one.** **Change it with an agent** on a system's page starts a new thread for that change, so each change has its own review. The agent reads the system first and changes only what you ask.
- **Your own follow you.** The design systems in your data folder sync through each server you use, so a system made on one machine is there on the others, and one removed is removed everywhere.
- **Each version keeps its copy** of the tokens it was made with, so it looks the same after a handoff, in the hosted app and behind a read-only link.
- **Libraries and fonts through Silt.** Artifacts' libraries and fonts load through Silt, which fetches each file once and keeps it, so opening an artifact never contacts a CDN and pages you've opened before work offline. Settings › Network can turn it off, so each page loads them from the CDNs itself. A server has the same setting for the hosted app and its links ([What Silt sends over the network](network.md)).
- **The agent checks its pages.** Where Node and Playwright are installed, the agent renders a page at a phone's width and a desktop's, in light and dark, before telling you about it, and reads an earlier version back to revise it after a handoff.

## The Artifacts page

**Artifacts** in the sidebar lists every artifact in the threads you can read, newest first, one row each. Filter by kind, project, your own threads or words in the title and description. **Pin** keeps one first, for you alone. The thread's owner can **Archive** one from its **Share** menu, which hides it from the thread's Artifacts tab and this page for everyone, until unarchived; it stays in the history.

Each artifact has a link of its own, `/t/<thread>/artifacts/<id>`, and `/v/<n>` for a version. **Share › Copy link** copies it.

## Checking a palette

`silt design palette` checks a chart's colours: lightness, chroma, and how far apart they stay under normal vision and colour-vision deficiencies; `silt design contrast` gives a text colour's contrast against its background. The agent's charting guidance uses them, and its default palette for a page with no design system passes them.
