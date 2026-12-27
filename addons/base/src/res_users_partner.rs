//! The contact of a user: who the user is wherever a record names a person, such as the author of a
//! message.

use erp_sdk::prelude::*;

/// The contact backing a user identity.
#[extend(ResUsers)]
pub struct ResUsersPartner {
    /// Every active user has one (`give_contacts`); an archived user from before may have none, and
    /// neither has the superuser. Deleting a linked contact is restricted. This is not
    /// self-writable. The contact follows later changes of the user's name and email address
    /// (`follow`), never the other way round.
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        index = true,
        copy = false
    )]
    pub partner_id: Option<RecId>,
}

/// A text without the spaces around it; NULL where nothing is left.
fn trimmed(cell: Cell) -> Cell {
    match cell {
        Cell::Str(text) if text.trim().is_empty() => Cell::Null,
        Cell::Str(text) => Cell::Str(text.trim().into()),
        other => other,
    }
}

/// The name and the email address in the contacts of `users` while those follow. A contact refuses
/// a blank name: the login stands in.
pub(crate) async fn identities(users: &Records, tx: &mut Transaction) -> Result<Vec<[Cell; 2]>> {
    let users = users.sudo(true);
    let names = users.cells(tx, "name").await?;
    let logins = users.cells(tx, "login").await?;
    let emails = users.cells(tx, "email").await?;
    Ok(names
        .into_iter()
        .zip(logins)
        .zip(emails)
        .map(|((name, login), email)| match trimmed(name) {
            Cell::Null => [trimmed(login), trimmed(email)],
            name => [name, trimmed(email)],
        })
        .collect())
}

/// Give each active user of `users` without a contact one of their own, with the user's name and
/// email address. It belongs to no company, since a user can work in several.
pub(crate) async fn give_contacts(users: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush_model(users.model_id()).await?;
    let rows = tx
        .query(
            "SELECT id FROM res_users \
             WHERE id = ANY($1) AND active AND partner_id IS NULL ORDER BY id",
            &[&users.ids()],
        )
        .await?;
    // whoever may make the user may make the contact; the defaults for contacts made by hand stay out
    let env = users.env().sudo(true).without_default_overrides();
    for rows in rows.chunks(1000) {
        let ids = rows
            .iter()
            .map(|row| row.try_get(0))
            .collect::<std::result::Result<Vec<i64>, _>>()
            .map_err(|error| Error::db(format!("user without a contact: {error}")))?;
        let users = env.records("res.users")?.browse(ids)?;
        let vals = identities(&users, tx)
            .await?
            .into_iter()
            .map(|[name, email]| {
                RawVals::new()
                    .set_cell("name", name)
                    .set_cell("email", email)
            })
            .collect();
        let contacts = env.records("res.partner")?.create(tx, vals).await?;
        // works the language out now; later that would need the caller's right to read languages
        contacts.cells(tx, "lang").await?;
        let contacts = contacts.ids();
        if contacts.len() != users.len() {
            return Err(Error::programming(format!(
                "{} contacts created for {} users",
                contacts.len(),
                users.len()
            )));
        }
        for (user, contact) in users.iter().zip(contacts) {
            // `write` asks for authority over the account, as for a change of who the user is
            user.write_base(tx, RawVals::new().set_cell("partner_id", Cell::Id(contact)))
                .await?;
        }
    }
    Ok(())
}

/// Hand a new name or email address of `users` on to their contacts. `before` is what `identities`
/// gave before the change: a contact that says something else was given by the caller or edited on
/// purpose, and keeps its value.
pub(crate) async fn follow(
    users: &Records,
    tx: &mut Transaction,
    before: Vec<[Cell; 2]>,
) -> Result<()> {
    // whoever may change the user may change the contact with it
    let users = users.sudo(true);
    let after = identities(&users, tx).await?;
    let linked = users.cells(tx, "partner_id").await?;
    let changed: Vec<_> = linked
        .into_iter()
        .zip(before.into_iter().zip(after))
        .filter_map(|(contact, (before, after))| match contact {
            Cell::Id(id) if before != after => Some((id, before, after)),
            _ => None,
        })
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    let contacts = users.env().records("res.partner")?;
    let held = contacts.browse(changed.iter().map(|(id, ..)| *id))?;
    let names = held.cells(tx, "name").await?;
    let emails = held.cells(tx, "email").await?;
    // one write for all contacts that get the same values
    let mut writes: Vec<(RawVals, Vec<i64>)> = Vec::new();
    for ((id, before, after), held) in changed.into_iter().zip(names.into_iter().zip(emails)) {
        let mut vals = RawVals::new();
        for (field, held, before, after) in [
            ("name", held.0, &before[0], &after[0]),
            ("email", held.1, &before[1], &after[1]),
        ] {
            if before != after && trimmed(held) == *before {
                vals = vals.set_cell(field, after.clone());
            }
        }
        match writes.iter_mut().find(|(same, _)| *same == vals) {
            _ if vals.is_empty() => {}
            Some((_, ids)) => ids.push(id),
            None => writes.push((vals, vec![id])),
        }
    }
    for (vals, ids) in writes {
        for ids in ids.chunks(1000) {
            let contacts = contacts.browse(ids.iter().copied())?;
            contacts.write(tx, vals.clone()).await?;
        }
    }
    Ok(())
}
