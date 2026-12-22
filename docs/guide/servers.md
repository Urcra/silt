# Work with several servers, or keep a project on one machine

One machine can be signed in to several servers: your company's and an open-source project's, say. Each thread syncs only with its own server, and nothing of it reaches the others.

## Signing in
Sign in to each server:

```sh
silt auth login --server https://silt.work.example
silt auth login --server https://silt.oss.example
silt auth status
```

The first server you signed in to is the default. Signing in also makes a workspace for each server's org ([An org's workspace](workspaces.md#an-org-s-workspace)), and the Default workspace keeps the first server: signed out of it, its new threads wait on this machine until you sign in again or give Default another server in Settings › Workspaces.

## Where threads go
A new thread goes where its project says, else to the default server. A teammate's thread syncs with the server it came from. To choose where a project's new threads go, run this in a clone of it:

```sh
silt project home https://silt.oss.example
```

You can also pick the server under "New threads sync with" in the web UI's Settings, under Projects. Threads already on a server stay there, as other machines and people may hold them.

## Keeping a project on this machine
Some work shouldn't reach any server. Keep it local:

```sh
silt project home local
```

Its new threads never sync. `silt log` says "this machine only", and sharing them is refused. To move them to a server later, choose one with `silt project home <url>`. They sync there from then on, with all their history.

A project without a remote, whether a repository with none or a folder without git, is kept on this machine from the start. Run `silt project home <url>` in it to give it a server.

## Pausing a server
A server that's down for a while, or runs an older Silt than this machine, can be paused rather than signed out of. Pause it under Settings › Devices and sync, where each server says how its sync goes, or in a terminal:

```sh
silt auth pause --server https://silt.work.example
silt auth resume --server https://silt.work.example
```

While it's paused, Silt sends it nothing and asks it nothing: no sync, inbox, org or project settings. The sign-in is kept, so resuming needs no new sign-in. Its threads keep recording on this machine and catch up once you resume it. New threads of its projects wait here too: they never go to another server instead. An org's rules keep applying while its server is paused, as they were last fetched.

## In the web UI
The workspace switcher at the top of the sidebar picks what you see: all workspaces, or one of them, such as Default or a server's org's.

The sidebar, Needs you and the graph follow it, and Settings' Org and Devices are its server's. The inbox, search and Settings' Projects gather what every server has.

To sign out of one server, run `silt auth logout --server <url>`; to stop syncing with it for a while, pause it instead.
