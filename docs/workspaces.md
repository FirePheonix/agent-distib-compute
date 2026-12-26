# Workspaces

A workspace is a folder on your main computer, with one or several projects in it, that jobs on every device can work on. You make one once; after that no job has to be told where the code is, and no device starts from an empty folder.

```
mito workspace init D:\projects        # writes MITO.md there
mito agent claude "fix the login page" -w projects -d my-phone
mito workspace changes projects         # what came back
mito apply <job id>                     # put it into the folder
```

In the apps: **Workspaces** on the computer, **Jobs → Workspaces** on the phone. Agents have `mito_workspaces` and `mito_apply`, and an agent started from inside a workspace works in it by itself.

## What happens in a job

1. The job reaches a device. The device asks the main computer for the workspace and says which snapshot it already has.
2. The main computer records the folder as it is at that moment, work you haven't committed or pushed included, and answers with only what changed. The first time that is everything.
3. The device updates its own copy and makes the job a folder from it. Two jobs at once each have their own.
4. The agent reads `MITO.md`, then works. Its edits, over all the projects, become one diff.
5. The diff goes back to the main computer and waits. Applying it changes the real folder: all of it, or nothing. Changes from several devices are merged; if the same lines changed, nothing is touched and it says so.
6. The next job, on any device, starts from the folder with those changes in it.

## Changes that apply themselves

Off unless you turn it on, for each workspace: the switch next to it in the apps, or `mito workspace auto on`.

- When a job succeeds, its changes go into the folder without waiting for you. Failed and cancelled jobs' changes still wait, and so does everything that finished before you turned it on.
- If the same lines changed in the folder in the meantime, the folder isn't touched. For an agent's job, the same kind of agent gets the folder as it is now and the changes that didn't fit, and combines the two; that is one more agent run, with its usual cost. If its result clashes too, it waits for you with the reason next to it.
- **Undo**, or `mito undo <job id>`, takes one job's changes out and keeps later ones. If later changes touched the same lines, it says so and changes nothing. What you undo doesn't come back by itself.
- Two changes can merge and still not work together, so run your checks.

## MITO.md

```
---
workspace: projects
---

# projects

web is the site, api the server. Check a change with `npm run check` in its folder.
```

The part between the lines is the name. The rest is for you to write: every agent reads it first.

## What is sent

- Files the projects track, and new files they don't ignore.
- Not: ignored files, `node_modules`, `target` and other build folders, untracked files over 50 MB.
- Not, unless a project tracks them in git: `.env` files, keys and certificates (`*.pem`, `*.key`, `id_rsa`…), `.npmrc`.
- The projects' git histories are not sent; a device has the files as they are now.

Snapshots are kept in a repository next to the coordinator's database. Your projects' own `.git` folders are only read.

## Limits

- The folder is on the computer the coordinator runs on, which needs git and has to be on when a job starts.
- Devices need Mitochondria 0.1.13 or newer; a phone also needs its Linux box.
- Dependencies aren't part of a workspace: an agent that needs `node_modules` installs them in its job.
- A copy no job used for a month is removed from the device, and comes back when needed.
