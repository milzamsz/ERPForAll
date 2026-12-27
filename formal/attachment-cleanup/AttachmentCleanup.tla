-------------------------- MODULE AttachmentCleanup --------------------------
\* SPDX-License-Identifier: MIT OR Apache-2.0
\* Can an attachment that was saved lose its file?
\*
\* ERPForAll keeps one copy of a file, whoever attaches it: one `ir_blob` row and one object in the store per SHA-256. When the last
\* attachment is gone, background jobs remove the row and the object. Any node may attach the file at that same moment, any
\* connection may break, and the store takes no part in the database transaction: it can carry out a delete request after the job
\* that sent it is over. So the id of the upload that brought an object is a part of its address, and when a sweep has started on
\* the object, the same file gets a new row and a new address. TLC tries every order of these steps for one file; check.sh runs it.
\*
\* Each action below is one SQL statement or one store call of the code and names the function it stands for. Reading a snapshot
\* and locking rows are separate, because other nodes act in between. Writes and the commit after them are one action where nobody
\* can notice what lies between: the writes are not visible yet, and whoever needs the row waits for its lock or passes over it.
\* A store call is never joined with anything. Files: addons/base/src/attachments/{link,gc,upload,cleanup}.rs,
\* crates/erp-blob/src/{object,local}.rs.
\*
\* Two things are simpler here. A job that takes many rows takes them one by one. And a linker reads and locks a row in one step:
\* when a job has changed the row since the linker's snapshot, PostgreSQL refuses the lock, and the transaction starts again (the
\* tests a_transaction_that_sees_a_swept_file_in_use_starts_again and .._only_marked_starts_again see to that).

EXTENDS TLC

CONSTANTS
  Linkers,               \* transactions that attach this file at the same time; each may attach again and again
  Addresses,             \* addresses in the store. The code uses each one once; here one that nothing knows any more counts as new
  DeleteOutlivesSweep,   \* TRUE: a delete request can still reach the store after the transaction that sent it has ended
  Broken                 \* "nothing", or the one protection that is taken away to see that the check notices

VARIABLES
  row,        \* per address: the committed ir_blob row: state "none", "live" or "deleting"; old: past the grace; swept: sweep_started_at is set
  object,     \* per address: the store has the object
  queued,     \* the addresses whose rows ir_blob_gc_candidate names
  late,       \* the addresses that a delete request of an ended sweep may still reach
  attached,   \* the linkers whose committed ir_attachment row points to a row
  staged,     \* per linker: the store has the staging object of its upload
  upload,     \* per linker: its ir_blob_upload row: "ready", "expired", "failed", "consumed" or "gone"
  own,        \* per linker: the address that the id of its upload stands for (object_id)
  source,     \* per linker: "upload" (Source::Upload), "stream" (Source::Staged) or "copy" (Source::Blob)
  step,       \* per linker: how far its transaction is
  saw,        \* per linker: the row's state when the linker locked it; "none": it inserted the row
  on,         \* per linker: the address of the row that it locks or inserts and that its attachment points to
  job,        \* how far the running maintenance transaction is; ownership::lock allows one at a time in the whole cluster
  target,     \* the address whose row that transaction works on
  seen,       \* whether the snapshot of the job's current statement shows an attachment to it
  cleaned     \* the linker whose upload the staging cleaner works on

vars == <<row, object, queued, late, attached, staged, upload, own, source, step, saw, on, job, target, seen, cleaned>>
linker == <<source, step, saw, on>>
files == <<staged, upload, own>>
sweep == <<job, target, seen, cleaned>>

NoRow == [state |-> "none", old |-> FALSE, swept |-> FALSE]
Live == [state |-> "live", old |-> FALSE, swept |-> FALSE]
Nobody == "nobody"
Nowhere == "nowhere"

Init ==
  /\ row = [a \in Addresses |-> NoRow] /\ object = [a \in Addresses |-> FALSE] /\ queued = {} /\ late = {} /\ attached = {}
  /\ staged = [l \in Linkers |-> TRUE] /\ upload = [l \in Linkers |-> "ready"]
  /\ own \in {f \in [Linkers -> Addresses] : \A l, m \in Linkers : l # m => f[l] # f[m]}
  /\ source = [l \in Linkers |-> "upload"] /\ step = [l \in Linkers |-> "idle"]
  /\ saw = [l \in Linkers |-> "none"] /\ on = [l \in Linkers |-> Nowhere]
  /\ job = "none" /\ target = Nowhere /\ seen = FALSE /\ cleaned = Nobody

------------------------------------------------------------------------------
\* Locks

Working(l) == step[l] \in {"row locked", "bytes proved", "row revived"}

\* ir_blob_upload.state = 1: the only rows that mark_upload_state of upload.rs changes. It waits for the cleaner's FOR UPDATE and
\* then finds the row gone.
Open(l) == upload[l] \in {"ready", "expired"} /\ cleaned # l

\* FOR KEY SHARE of link.rs, held until the transaction ends. The jobs' FOR UPDATE SKIP LOCKED passes over such a row.
SharedByLinker(a) == Broken # "linker takes no row lock" /\ \E l \in Linkers : Working(l) /\ saw[l] # "none" /\ on[l] = a

\* Uncommitted ir_blob rows. Another INSERT of the same digest (index ir_blob_usable) or address (ir_blob_object) waits for them.
Inserted == {on[l] : l \in {m \in Linkers : Working(m) /\ saw[m] = "none"}}

\* FOR UPDATE of sweep_remove, held until its transaction ends: a linker's FOR KEY SHARE waits for it.
LockedBySweep(a) == target = a /\ job \in {"row removed", "delete sent", "object deleted"}

\* A row that a new attachment of the file may use; the index ir_blob_usable allows one per digest.
Usable(a) == row[a].state # "none" /\ (~row[a].swept \/ Broken = "address used again")

------------------------------------------------------------------------------
\* Attaching the file: link.rs, inside the business transaction. Any step may be the last one: see LinkerEnds.

\* Uploader::stage has stored the bytes and committed its row; link consumes that row, which locks it, or copies an attachment.
LinkerStarts(l) ==
  /\ step[l] = "idle"
  /\ \/ upload[l] = "ready" /\ on' = [on EXCEPT ![l] = own[l]]
        /\ \E from \in {"upload", "stream"} : source' = [source EXCEPT ![l] = from]
     \/ \E other \in attached : on' = [on EXCEPT ![l] = on[other]] /\ source' = [source EXCEPT ![l] = "copy"]
  /\ step' = [step EXCEPT ![l] = "started"]
  /\ UNCHANGED <<row, object, queued, late, attached, files, saw, sweep>>

\* link.rs step 2, SELECT .. FOR KEY SHARE of the usable row or, for a copy, of the row it names; and step 3, INSERT .. ON CONFLICT DO
\* NOTHING, when there is no usable row.
LinkerLocksRow(l) ==
  /\ step[l] = "started"
  /\ \/ \E a \in Addresses :
          /\ IF source[l] = "copy" THEN a = on[l] /\ (Usable(a) \/ row[a].state = "live") ELSE Usable(a)
          /\ ~LockedBySweep(a)
          /\ on' = [on EXCEPT ![l] = a] /\ saw' = [saw EXCEPT ![l] = row[a].state]
     \/ /\ source[l] # "copy" /\ \A a \in Addresses : ~Usable(a)
        /\ Inserted = {} /\ row[on[l]].state = "none"
        /\ UNCHANGED <<on, saw>>
  /\ step' = [step EXCEPT ![l] = "row locked"]
  /\ UNCHANGED <<row, object, queued, late, attached, files, source, sweep>>

\* link.rs step 4. A live row is trusted. Otherwise promote (create-only; an object that is there is accepted) or, without bytes of
\* its own, prove_present. When neither works the transaction fails: only LinkerEnds is left.
LinkerProvesBytes(l) ==
  /\ step[l] = "row locked"
  /\ \/ saw[l] = "live" /\ UNCHANGED object
     \/ saw[l] # "live" /\ source[l] # "copy" /\ (object[on[l]] \/ staged[l]) /\ object' = [object EXCEPT ![on[l]] = TRUE]
     \/ saw[l] # "live" /\ source[l] = "copy" /\ object[on[l]] /\ UNCHANGED object
  /\ step' = [step EXCEPT ![l] = "bytes proved"]
  /\ UNCHANGED <<row, queued, late, attached, files, source, saw, on, sweep>>

\* link.rs step 4, SELECT .. FOR NO KEY UPDATE and UPDATE ir_blob SET state = 0: waits for another linker that does the same.
LinkerRevives(l) ==
  /\ step[l] = "bytes proved" /\ saw[l] = "deleting"
  /\ row[on[l]].state # "none" /\ ~LockedBySweep(on[l])
  /\ \A other \in Linkers : step[other] # "row revived" \/ on[other] # on[l]
  /\ step' = [step EXCEPT ![l] = "row revived"]
  /\ UNCHANGED <<row, object, queued, late, attached, files, source, saw, on, sweep>>

\* Uploader::create writes the outcome of a stream after its transaction, unless the upload row is gone or the node stops. In the last
\* case the upload waits until it expires: create told nobody its id, so nothing links it again.
StreamLeaves(l, outcomes) ==
  /\ source[l] = "stream"
  /\ IF Open(l) THEN \E outcome \in outcomes \cup {"expired"} : upload' = [upload EXCEPT ![l] = outcome] ELSE UNCHANGED upload

\* The business transaction commits: the attachment, the row and, for an upload, its state 2. For a stream, after_commit writes
\* state 2 later, or 3 when the reply to COMMIT was lost.
LinkerCommits(l) ==
  /\ \/ step[l] = "row revived"
     \/ step[l] = "bytes proved" /\ saw[l] = "none"
     \/ step[l] = "bytes proved" /\ saw[l] = "live"
        /\ row[on[l]].state # "none" /\ ~LockedBySweep(on[l])  \* the foreign key of blob_id
  /\ attached' = attached \cup {l}
  /\ row' = IF saw[l] = "live" THEN row ELSE [row EXCEPT ![on[l]] = Live]
  /\ step' = [step EXCEPT ![l] = "attached"] /\ source' = [source EXCEPT ![l] = "upload"] /\ saw' = [saw EXCEPT ![l] = "none"]
  /\ \/ source[l] = "upload" /\ upload' = [upload EXCEPT ![l] = "consumed"]
     \/ StreamLeaves(l, {"consumed", "failed"})
     \/ source[l] = "copy" /\ UNCHANGED upload
  /\ UNCHANGED <<object, queued, late, staged, own, on, sweep>>

\* An error, a serialization failure or a lost connection: everything but the object is undone. The unit of work may start again.
LinkerEnds(l) ==
  /\ step[l] = "started" \/ Working(l)
  /\ step' = [step EXCEPT ![l] = "idle"] /\ source' = [source EXCEPT ![l] = "upload"]
  /\ saw' = [saw EXCEPT ![l] = "none"] /\ on' = [on EXCEPT ![l] = Nowhere]
  /\ \/ source[l] # "stream" /\ UNCHANGED upload
     \/ StreamLeaves(l, {"failed"})  \* UploadOutcomeGuard
  /\ UNCHANGED <<row, object, queued, late, attached, staged, own, sweep>>

\* A user removes the attachment; the trigger ir_attachment_gc_delete names the blob for collection in the same transaction.
AttachmentRemoved(l) ==
  /\ l \in attached
  /\ attached' = attached \ {l} /\ queued' = queued \cup {on[l]}
  /\ step' = [step EXCEPT ![l] = "idle"] /\ on' = [on EXCEPT ![l] = Nowhere]
  /\ UNCHANGED <<row, object, late, files, source, saw, sweep>>

UploadExpires(l) ==
  /\ upload[l] = "ready" /\ upload' = [upload EXCEPT ![l] = "expired"]
  /\ UNCHANGED <<row, object, queued, late, attached, staged, own, linker, sweep>>

\* The same file is uploaded once more, for the next attachment, under an id that nothing knows.
UploadedAgain(l) ==
  /\ step[l] = "idle" /\ upload[l] = "gone"
  /\ \E a \in Addresses :
       /\ row[a].state = "none" /\ ~object[a] /\ a \notin queued \cup late /\ target # a
       /\ \A m \in Linkers : own[m] # a /\ on[m] # a
       /\ own' = [own EXCEPT ![l] = a]
  /\ upload' = [upload EXCEPT ![l] = "ready"] /\ staged' = [staged EXCEPT ![l] = TRUE]
  /\ UNCHANGED <<row, object, queued, late, attached, linker, sweep>>

------------------------------------------------------------------------------
\* Collecting: gc.rs, job base.attachment_gc. Each transaction starts with cleanup::start, which waits for any other one.
\* A statement reads its snapshot first and locks rows later; in between a linker may commit. A row that changed meanwhile is
\* read again after the lock, an attachment that came meanwhile is not.

JobReads(name, a) == job = "none" /\ job' = name /\ target' = a /\ seen' = (\E l \in attached : on[l] = a)
JobIsOver == job' = "none" /\ target' = Nowhere /\ seen' = FALSE

\* mark_unreferenced takes the candidate and looks for attachments,
MarkReads(a) ==
  /\ a \in queued /\ JobReads("marking", a) /\ queued' = queued \ {a}
  /\ UNCHANGED <<row, object, late, attached, files, linker, cleaned>>

\* locks the row, marks it `deleting` and starts the grace again; a row that a linker holds is queued again. Commit.
MarkWrites ==
  /\ job = "marking" /\ JobIsOver
  /\ IF row[target].state = "none" THEN UNCHANGED <<row, queued>>
     ELSE IF SharedByLinker(target) THEN queued' = queued \cup {target} /\ UNCHANGED row
     ELSE IF seen THEN UNCHANGED <<row, queued>>
     ELSE row' = [row EXCEPT ![target].state = "deleting", ![target].old = FALSE] /\ UNCHANGED queued
  /\ UNCHANGED <<object, late, attached, files, linker, cleaned>>

GracePasses(a) ==
  /\ row[a].state = "deleting" /\ ~row[a].old /\ row' = [row EXCEPT ![a].old = TRUE]
  /\ UNCHANGED <<object, queued, late, attached, files, linker, sweep>>

\* sweep_mark: a transaction of its own, so that the mark survives a removal that fails. It takes swept rows again, which changes
\* nothing here.
SweepMarkReads(a) ==
  /\ row[a].old /\ ~row[a].swept /\ JobReads("sweep marking", a)
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, cleaned>>

Due == row[target].state = "deleting" /\ row[target].old /\ ~seen /\ ~SharedByLinker(target)

SweepMarkWrites ==
  /\ job = "sweep marking" /\ JobIsOver
  /\ row' = IF Due THEN [row EXCEPT ![target].swept = TRUE] ELSE row
  /\ UNCHANGED <<object, queued, late, attached, files, linker, cleaned>>

\* sweep_remove: reads,
RemoveReads(a) ==
  /\ row[a].old /\ row[a].swept /\ JobReads("removing", a)
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, cleaned>>

\* locks the row FOR UPDATE, checks it again and deletes it, not committed; the foreign key refuses while an attachment points to it,
RemoveLocksRow ==
  /\ job = "removing"
  /\ IF Due /\ row[target].swept /\ \A l \in attached : on[l] # target
     THEN job' = "row removed" /\ UNCHANGED <<target, seen>> ELSE JobIsOver
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, cleaned>>

\* calls the store's delete_many,
RemoveSendsDelete ==
  /\ job = "row removed" /\ job' = "delete sent"
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, target, seen, cleaned>>

\* the store carries the request out; the client may have sent it twice, and one answer is enough. Only the sweep calls delete_many
\* (rule R of gc.rs); another caller would need its own request and its own step after the answer.
StoreDeletes ==
  /\ job = "delete sent" /\ job' = "object deleted" /\ object' = [object EXCEPT ![target] = FALSE]
  /\ late' \in {late} \cup (IF DeleteOutlivesSweep THEN {late \cup {target}} ELSE {})
  /\ UNCHANGED <<row, queued, attached, files, linker, target, seen, cleaned>>

\* The store carries out a request that nobody waits for any more.
StoreDeletesLate(a) ==
  /\ a \in late /\ late' = late \ {a} /\ object' = [object EXCEPT ![a] = FALSE]
  /\ UNCHANGED <<row, queued, attached, files, linker, sweep>>

\* sweep_remove commits when the store has answered.
RemoveCommits ==
  /\ job = "object deleted" /\ JobIsOver /\ row' = [row EXCEPT ![target] = NoRow]
  /\ UNCHANGED <<object, queued, late, attached, files, linker, cleaned>>

\* A maintenance transaction ends without a commit: a store error, a stopped node, a lost database connection. PostgreSQL undoes
\* its changes and releases its locks. A delete request on its way is not called back: the S3 client repeats it for up to three
\* minutes, and a request that was sent can be carried out after the client has gone.
JobEnds ==
  /\ job # "none" /\ JobIsOver /\ cleaned' = Nobody
  /\ queued' = IF job = "marking" THEN queued \cup {target} ELSE queued
  /\ late' = IF job = "delete sent" /\ DeleteOutlivesSweep THEN late \cup {target} ELSE late
  /\ UNCHANGED <<row, object, attached, files, linker>>

\* A committed removal in the wrong order, only for Broken: the row goes first, the object after the commit.
RemoveCommitsFirst ==
  /\ Broken = "object deleted after the commit" /\ job = "row removed"
  /\ JobIsOver /\ row' = [row EXCEPT ![target] = NoRow] /\ late' = late \cup {target}
  /\ UNCHANGED <<object, queued, attached, files, linker, cleaned>>

------------------------------------------------------------------------------
\* Cleaning up uploads: gc.rs clean_staging, job base.attachment_clean_staging.

\* It locks an upload that is consumed, failed or expired; a linker that consumes the upload in an open transaction holds the lock.
CleanLocksUpload(l) ==
  /\ job = "none" /\ job' = "cleaning" /\ cleaned' = l /\ target' = own[l]
  /\ upload[l] \in {"consumed", "failed", "expired"}
  /\ ~(source[l] = "upload" /\ (step[l] = "started" \/ Working(l)))
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, seen>>

CleanDeletesStaged ==
  /\ job = "cleaning" /\ job' = "staging cleaned" /\ staged' = [staged EXCEPT ![cleaned] = FALSE]
  /\ UNCHANGED <<row, object, queued, late, attached, upload, own, linker, target, seen, cleaned>>

\* The bytes of an upload may have been promoted by a transaction that failed. When the upload has no row of its own, one is made for
\* the sweep to find. For a consumed upload the store is asked first: its file was there already, and only an earlier try can have
\* left an object. The INSERT waits for an uncommitted row of a linker. Then the upload row goes. Commit.
CleanAdopts ==
  /\ job = "staging cleaned" /\ JobIsOver /\ cleaned' = Nobody
  /\ IF row[target].state # "none" \/ (upload[cleaned] = "consumed" /\ ~object[target]) THEN UNCHANGED row
     ELSE target \notin Inserted /\ row' = [row EXCEPT ![target] = [state |-> "deleting", old |-> FALSE, swept |-> TRUE]]
  /\ upload' = [upload EXCEPT ![cleaned] = "gone"] /\ own' = [own EXCEPT ![cleaned] = Nowhere]
  /\ UNCHANGED <<object, queued, late, attached, staged, linker>>

------------------------------------------------------------------------------
\* Reconciling: gc.rs reconcile_chunk, job base.attachment_reconcile.

ReconcileReads(a) ==
  /\ row[a].state # "none" /\ JobReads("reconciling", a)
  /\ UNCHANGED <<row, object, queued, late, attached, files, linker, cleaned>>

\* A live row without an attachment is queued; a `deleting` one with an attachment is made live after its bytes were proved.
ReconcileWrites ==
  /\ job = "reconciling" /\ JobIsOver
  /\ queued' = IF row[target].state = "live" /\ ~seen THEN queued \cup {target} ELSE queued
  /\ row' = IF row[target].state = "deleting" /\ seen /\ ~SharedByLinker(target) /\ object[target]
            THEN [row EXCEPT ![target].state = "live", ![target].old = FALSE] ELSE row
  /\ UNCHANGED <<object, late, attached, files, linker, cleaned>>

------------------------------------------------------------------------------

Next ==
  \/ \E l \in Linkers : LinkerStarts(l)
  \/ \E l \in Linkers : LinkerLocksRow(l)
  \/ \E l \in Linkers : LinkerProvesBytes(l)
  \/ \E l \in Linkers : LinkerRevives(l)
  \/ \E l \in Linkers : LinkerCommits(l)
  \/ \E l \in Linkers : LinkerEnds(l)
  \/ \E l \in Linkers : AttachmentRemoved(l)
  \/ \E l \in Linkers : UploadExpires(l)
  \/ \E l \in Linkers : UploadedAgain(l)
  \/ \E l \in Linkers : CleanLocksUpload(l)
  \/ \E a \in Addresses : MarkReads(a)
  \/ \E a \in Addresses : GracePasses(a)
  \/ \E a \in Addresses : SweepMarkReads(a)
  \/ \E a \in Addresses : RemoveReads(a)
  \/ \E a \in Addresses : StoreDeletesLate(a)
  \/ \E a \in Addresses : ReconcileReads(a)
  \/ MarkWrites \/ SweepMarkWrites \/ RemoveLocksRow \/ RemoveSendsDelete \/ StoreDeletes \/ RemoveCommits \/ RemoveCommitsFirst
  \/ JobEnds \/ CleanDeletesStaged \/ CleanAdopts \/ ReconcileWrites

Spec == Init /\ [][Next]_vars

------------------------------------------------------------------------------
\* The promise: a file that a saved attachment points to is there.

SavedFileIsThere == \A l \in attached : row[on[l]].state # "none" /\ object[on[l]]

\* What link.rs relies on when it trusts a live row (its invariant I1). It holds for a `deleting` row too, until a sweep starts on it:
\* prove_present of link.rs guards only against a store that lost an object by itself.
UnsweptRowHasItsBytes == \A a \in Addresses : row[a].state # "none" /\ ~row[a].swept => object[a]

\* No code lists the store: an object that neither a row nor an upload names would stay there for ever.
EveryObjectIsKnown ==
  \A a \in Addresses : object[a] => row[a].state # "none" \/ a \in Inserted \/ \E l \in Linkers : own[l] = a

\* Any linker may play any part, at any address.
Alike == Permutations(Linkers) \cup Permutations(Addresses)

\* Guards against a slip in the model itself: no variable takes a value that the comments above do not name.
ValuesAreKnown ==
  /\ row \in [Addresses -> [state : {"none", "live", "deleting"}, old : BOOLEAN, swept : BOOLEAN]]
  /\ object \in [Addresses -> BOOLEAN] /\ queued \subseteq Addresses /\ late \subseteq Addresses
  /\ attached \subseteq Linkers /\ staged \in [Linkers -> BOOLEAN]
  /\ upload \in [Linkers -> {"ready", "expired", "failed", "consumed", "gone"}] /\ own \in [Linkers -> Addresses \cup {Nowhere}]
  /\ source \in [Linkers -> {"upload", "stream", "copy"}]
  /\ step \in [Linkers -> {"idle", "started", "row locked", "bytes proved", "row revived", "attached"}]
  /\ saw \in [Linkers -> {"none", "live", "deleting"}] /\ on \in [Linkers -> Addresses \cup {Nowhere}]
  /\ job \in {"none", "marking", "sweep marking", "removing", "row removed", "delete sent", "object deleted", "cleaning",
              "staging cleaned", "reconciling"}
  /\ target \in Addresses \cup {Nowhere} /\ seen \in BOOLEAN /\ cleaned \in Linkers \cup {Nobody}
==============================================================================
