//! Methods of the provider: where new people go, the accounts of SIM cards, and places in a list.

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::rows::Row;
use super::Contacts;
use crate::java;
use crate::services::accounts::has_account;
use crate::services::activity::broadcasts::broadcasts;

const SIM_ACCOUNT: &str = "android/provider/ContactsContract$SimAccount";
/// `PinnedPositions.DEMOTED`.
const DEMOTED: i64 = -1;

fn text(env: &Env, bundle: Ref, key: &str) -> Result<Option<String>, Thrown> {
    if bundle.is_null() {
        return Ok(None);
    }
    let types = "(Ljava/lang/String;)Ljava/lang/String;";
    java::string(env, env.call::<Ref>(bundle, "getString", types, (env.new_string(key)?,))?)
}

fn number(env: &Env, bundle: Ref, key: &str) -> Result<i32, Thrown> {
    if bundle.is_null() {
        return Ok(-1);
    }
    env.call(bundle, "getInt", "(Ljava/lang/String;I)I", (env.new_string(key)?, -1))
}

fn new_bundle(env: &Env) -> Result<Ref, Thrown> {
    env.new_object("android/os/Bundle", "()V", ())
}

impl Contacts {
    /// Refuses a caller without a right that apps of the shop never get.
    fn need(&self, env: &Env, permission: &str) -> Result<(), Thrown> {
        if self.session.may(permission) || super::super::is_from_shell() {
            return Ok(());
        }
        let text = format!("Permission Denial: requires {permission}");
        Err(env.throw("java/lang/SecurityException", &text))
    }

    /// The account in which a phone puts new people.
    fn default_account(&self, env: &Env) -> Result<Ref, Thrown> {
        let out = new_bundle(env)?;
        if let Some(row) = self.store.first(env, "SELECT name, type FROM default_account", &[])? {
            let [name, kind] = [&row[0], &row[1]].map(|v| v.to_text().text().into_owned());
            let names = (env.new_string(&name)?, env.new_string(&kind)?);
            let account =
                env.new_object("android/accounts/Account", "(Ljava/lang/String;Ljava/lang/String;)V", names)?;
            let types = "(Ljava/lang/String;Landroid/os/Parcelable;)V";
            env.call::<()>(out, "putParcelable", types, (env.new_string("key_default_account")?, account))?;
        }
        Ok(out)
    }

    fn set_default_account(&self, env: &Env, extras: Ref) -> Result<(), Thrown> {
        self.need(env, "android.permission.SET_DEFAULT_ACCOUNT_FOR_CONTACTS")?;
        let given = (text(env, extras, "account_name")?, text(env, extras, "account_type")?);
        let account = match given {
            (Some(name), Some(kind)) if !name.is_empty() && !kind.is_empty() => {
                let own = [Value::from(name.as_str()), Value::from(kind.as_str())];
                let sims = "SELECT 1 FROM sim_accounts WHERE name = ? AND type = ?";
                if !has_account(&self.session, &name, &kind) && self.store.first(env, sims, &own)?.is_none() {
                    return Err(env.throw_argument("Cannot set default account for invalid accounts."));
                }
                Some(own)
            }
            _ => None,
        };
        self.store.sql(env, "DELETE FROM default_account", &[])?;
        if let Some(own) = account {
            self.store.sql(env, "INSERT INTO default_account VALUES (?, ?)", &own)?;
        }
        Ok(())
    }

    fn change_sim(&self, env: &Env, extras: Ref, adds: bool) -> Result<(), Thrown> {
        self.need(env, "android.contacts.permission.MANAGE_SIM_ACCOUNTS")?;
        let slot = number(env, extras, "key_sim_slot_index")?;
        if slot < 0 {
            return Err(env.throw_argument("Sim slot is negative"));
        }
        if adds {
            let kind = number(env, extras, "key_sim_ef_type")?;
            let names =
                (text(env, extras, "key_sim_account_name")?, text(env, extras, "key_sim_account_type")?);
            let (Some(name), Some(of)) = names else {
                return Err(env.throw_argument("Account name or type is empty"));
            };
            let values = [
                Value::Int(slot.into()),
                Value::Int(kind.into()),
                Value::from(name.as_str()),
                Value::from(of.as_str()),
            ];
            self.store.sql(env, "INSERT OR REPLACE INTO sim_accounts VALUES (?, ?, ?, ?)", &values)?;
        } else {
            let own = [Value::Int(slot.into())];
            for row in self.store.sql(env, "SELECT name, type FROM sim_accounts WHERE slot = ?", &own)? {
                let [name, kind] = [&row[0], &row[1]].map(|v| v.to_text().text().into_owned());
                self.forget_account(env, &name, &kind)?;
            }
            self.store.sql(env, "DELETE FROM sim_accounts WHERE slot = ?", &own)?;
        }
        broadcasts(env).send_system(env, "android.provider.action.SIM_ACCOUNTS_CHANGED", |_| Ok(()))
    }

    fn sim_accounts(&self, env: &Env) -> Result<Ref, Thrown> {
        let sql = "SELECT name, type, slot, kind FROM sim_accounts ORDER BY slot, kind";
        let rows = self.store.sql(env, sql, &[])?;
        let all = env.new_object("java/util/ArrayList", "()V", ())?;
        for row in rows {
            let [name, kind] = [&row[0], &row[1]].map(|v| v.to_text().text().into_owned());
            let given = (
                env.new_string(&name)?,
                env.new_string(&kind)?,
                row[2].to_int() as i32,
                row[3].to_int() as i32,
            );
            let types = "(Ljava/lang/String;Ljava/lang/String;II)V";
            java::add(env, all, env.new_object(SIM_ACCOUNT, types, given)?)?;
        }
        let out = new_bundle(env)?;
        let types = "(Ljava/lang/String;Ljava/util/ArrayList;)V";
        env.call::<()>(out, "putParcelableArrayList", types, (env.new_string("key_sim_accounts")?, all))?;
        Ok(out)
    }

    /// Lets a phone propose somebody again after a person has said no.
    fn undemote(&self, env: &Env, argument: Option<&str>) -> Result<(), Thrown> {
        let Some(person) = argument.and_then(|text| text.parse::<i64>().ok()) else {
            return Err(env.throw_argument("Contact ID must be a valid long number"));
        };
        self.change(env, || {
            let sql = "SELECT _id FROM raw_contacts WHERE contact_id = ? AND pinned = ?";
            let row: Row = vec![("pinned".into(), Value::Int(0))];
            for raw in self.store.sql(env, sql, &[Value::Int(person), Value::Int(DEMOTED)])? {
                self.set(env, super::Kind::Raw, raw[0].to_int(), &row, true)?;
            }
            Ok(())
        })
    }

    pub(super) fn call(
        &self,
        env: &Env,
        method: &str,
        argument: Option<String>,
        extras: Ref,
    ) -> Result<Ref, Thrown> {
        match method {
            "undemote" => self.undemote(env, argument.as_deref())?,
            "queryDefaultAccount" => return self.default_account(env),
            "setDefaultAccount" => self.set_default_account(env, extras)?,
            "addSimAccount" => self.change_sim(env, extras, true)?,
            "removeSimAccount" => self.change_sim(env, extras, false)?,
            "querySimAccounts" => return self.sim_accounts(env),
            _ => {
                env.vm().note_missing(&format!("provider method {method}"));
                return Ok(Ref::NULL);
            }
        }
        new_bundle(env)
    }
}
