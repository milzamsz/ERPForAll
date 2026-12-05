# Draft issues for scripts/install.sh (not filed)

Found while verifying PR #7. Both are separate from that PR. Each block is meant to be pasted as one GitHub issue.
Facts below were seen on one machine (Linux x86_64, Docker 29.10.0 installed as a snap, 2026-12-05).

---

## Issue 1

**Title:** install.sh: `docker run --env-file` fails with a state directory under /tmp when Docker is a snap

**Body:**

`scripts/install.sh` stopped at step 6/8 with:

```
docker: --env-file: open /tmp/.../private/pg.env: no such file or directory
install: stopped during "6/8 Starting PostgreSQL and creating the roles and the database" (exit 125).
```

The file existed (`ls` showed `pg.env`, mode 600). `which docker` is `/snap/bin/docker`. A snap-confined Docker client
cannot read `/tmp`. Rerunning with `--state-dir /home/<user>/erpverify-state` (a non-hidden folder in `$HOME`) worked.

Not checked: whether the default state directory `~/.erpforall/local` (a hidden folder) has the same problem with a
snap Docker. Snap's home access normally excludes hidden folders, so it may.

Suggested fix (either): detect a snap Docker (`readlink -f "$(command -v docker)"` ends in `snapd`) and refuse early
with a message naming a non-hidden `--state-dir`; or pass the password to `docker run` through a path the client can
read. Documenting it in `docs/install.md` would also help.

Reproduce: install Docker from snap, run `scripts/install.sh --state-dir /tmp/x --pg-container t`.

---

## Issue 2 (lower priority, may be working as intended)

**Title:** install.sh: a failure after `docker volume create` leaves the PostgreSQL volume behind

**Body:**

`start_postgres` runs `docker volume create "$PG_VOLUME"` and then `docker run ...`. When `docker run` fails (see the
issue above), the volume stays. After I deleted the half-written state directory and ran again with the same
`--pg-container`, the script refused at step 2/8:

```
install: a Docker volume named erpverify-pg-data already exists and was not created by this script. Pick another name with --pg-container.
```

The message is wrong in this case: the script did create it. `--reset` would have cleaned it, because the failure
message says so, but it needs the state file, which I had removed.

Not checked: rerunning in the same, untouched state directory. That probably reuses the volume and works.

Suggested fix: record the volume in `state.env` (`set_state PG_VOLUME ...` already exists) before creating it, and
let step 2 accept a volume that `state.env` names; or remove the volume in the failure path of `start_postgres`.

Reproduce: make `docker run` fail once (for example with the snap problem above), delete the state directory, run again.
