// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Collaboration guide for agents running inside namvan sessions.

pub const GUIDE: &str = "\
---
name: namvan
description: Start helpers, delegate work, wait for results, report back, and clean up inside namvan sessions.
---

# namvan collaboration guide

You are running inside a namvan session. Other sessions keep running when you detach.
Use these commands. Do not type into another agent's terminal yourself.

## Who you are

```sh
namvan whoami
namvan list
```

Use `namvan whoami` for current names. `NAMVAN_SESSION` and `NAMVAN_PARENT` are launch-time names and can be reused after a rename.

## Start a helper

```sh
namvan start --name helper -- sh -c '...'
namvan start --name helper -- pi
```

A session started from inside another session becomes its child. Each parent may have
only a few live children. If start fails with a child limit, stop a finished helper
before starting another.

## Ask for work and wait

Prefer the mailbox. It does not interrupt typing.

```sh
namvan msg send helper -- please review the failing test
namvan msg recv --wait --timeout 60000
```

Send text into another session only when that agent is waiting or idle:

```sh
namvan msg send helper --input --safe -- please continue
```

`--safe` queues input until the user has stopped typing. A recipient change can
cancel delivery; check `namvan info helper`. Do not use `--force` unless the
user asked you to interrupt.

Wait for a helper to need attention or finish a turn:

```sh
namvan wait helper --until waiting --timeout 120000
namvan wait helper --until idle --timeout 120000
namvan screen helper
```

## Report status

namvan updates Claude Code, Codex, and pi status automatically when hooks or the pi extension are installed.
You can still report explicitly:

```sh
namvan status working
namvan status waiting
namvan status idle
```

Use `waiting` when you need the user to decide something.

## Report back and clean up

When a helper finishes, read its screen or mailbox, send the parent a short result,
and stop the helper if it is no longer needed:

```sh
namvan msg send parent -- helper finished: tests passed
namvan stop helper
```

Do not stop a session the user is still using. Do not start helpers in a loop.
";

pub fn print_guide() {
    print!("{GUIDE}");
}
