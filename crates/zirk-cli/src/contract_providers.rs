//! Which provider answers for a contract.
//!
//! A class can ask for a contract that no provider declares. The provider is
//! then the one whose class implements the contract, among those the module of
//! the class can receive. One from its own module or from an import of it comes
//! before the ones of the global modules. Two at the same distance are an
//! error, never a silent choice.

use std::collections::{BTreeSet, HashSet};

use crate::frontend::{portable_component_field, portable_framework_string};
use crate::project::ProjectError;
use crate::zpkg::{PortableFrameworkRecord, PortableFrameworkValue};

pub(crate) struct ContractProviders<'a> {
    records: &'a [PortableFrameworkRecord],
    checked: &'a zirk_sema::CheckedProgram,
}

impl<'a> ContractProviders<'a> {
    pub(crate) fn new(
        records: &'a [PortableFrameworkRecord],
        checked: &'a zirk_sema::CheckedProgram,
    ) -> Self {
        Self { records, checked }
    }

    /// The token of the provider that `consumer` receives when it asks for
    /// `wanted`, or `None` when nothing has to be chosen: `wanted` has its own
    /// provider, is not a contract, or no provider implements it.
    pub(crate) fn choose(
        &self,
        consumer: &PortableFrameworkRecord,
        wanted: &str,
    ) -> Result<Option<&'a str>, ProjectError> {
        if self
            .providers()
            .any(|(token, _)| base(token) == base(wanted))
        {
            return Ok(None);
        }
        let reachable = self.reachable(consumer);
        let among = |reachable: Option<&HashSet<&'a str>>| {
            self.providers()
                .filter(|(token, _)| self.implements(token, wanted))
                .filter(|(_, provider)| {
                    reachable
                        .is_none_or(|reachable| reachable.contains(provider.target.id.as_str()))
                })
                .map(|(token, _)| token)
                .collect::<BTreeSet<_>>()
        };
        let mut chosen = among(reachable.as_ref());
        if chosen.is_empty() && reachable.is_some() {
            chosen = among(Some(&self.exported(self.global_modules())));
        }
        let mut tokens = chosen.iter().copied();
        match (tokens.next(), tokens.next()) {
            (Some(token), None) => Ok(Some(token)),
            (None, _) => Ok(None),
            (Some(_), Some(_)) => Err(ProjectError(format!(
                "`{}` receives `{wanted}`, and {} implement it; leave one of them in the `providers` of its module, or ask for the class",
                consumer.target_name,
                chosen
                    .iter()
                    .map(|token| format!("`{token}`"))
                    .collect::<Vec<_>>()
                    .join(" and ")
            ))),
        }
    }

    fn providers(&self) -> impl Iterator<Item = (&'a str, &'a PortableFrameworkRecord)> {
        self.records
            .iter()
            .filter(|record| record.schema == "provider")
            .filter_map(|record| Some((text(record, "token")?, record)))
    }

    fn implements(&self, class: &str, wanted: &str) -> bool {
        let checked = self.checked;
        let Some(class) = checked.classes.iter().find(|known| known.name == class) else {
            return false;
        };
        if wanted.contains('<') {
            return class.contract_instances.iter().any(|instance| {
                checked.describe_type(zirk_sema::Type::of(zirk_sema::Base::ContractInstance(
                    *instance,
                ))) == wanted
            });
        }
        let mut pending = class.contracts.clone();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            let contract = &checked.contracts[id as usize];
            if zirk_ast::declared_name(&contract.name) == wanted {
                return true;
            }
            if seen.insert(id) {
                pending.extend(contract.implements.iter().map(|link| link.contract));
            }
        }
        false
    }

    /// The providers that the modules of `consumer` have or import, or `None`
    /// when it belongs to no module.
    fn reachable(&self, consumer: &PortableFrameworkRecord) -> Option<HashSet<&'a str>> {
        let owners = self
            .modules()
            .filter(|module| {
                ["controllers", "providers"].iter().any(|field| {
                    listed(module, field).any(|name| self.names_consumer(name, consumer))
                })
            })
            .collect::<Vec<_>>();
        if owners.is_empty() {
            return None;
        }
        let mut reachable = HashSet::new();
        for owner in owners {
            reachable.extend(self.listed_providers(owner, "providers"));
            reachable.extend(self.exported(self.listed_modules(owner, "imports")));
        }
        Some(reachable)
    }

    /// What these modules offer, with the modules that they export in turn.
    fn exported(&self, mut pending: Vec<&'a PortableFrameworkRecord>) -> HashSet<&'a str> {
        let mut exported = HashSet::new();
        let mut seen = HashSet::new();
        while let Some(module) = pending.pop() {
            if seen.insert(module.target.id.as_str()) {
                exported.extend(self.listed_providers(module, "exports"));
                pending.extend(self.listed_modules(module, "exports"));
            }
        }
        exported
    }

    /// The global modules that some module imports.
    fn global_modules(&self) -> Vec<&'a PortableFrameworkRecord> {
        self.modules()
            .filter(|global| {
                crate::framework_routes::is_global_module(global)
                    && self
                        .modules()
                        .any(|module| listed(module, "imports").any(|name| names(name, global)))
            })
            .collect()
    }

    fn modules(&self) -> impl Iterator<Item = &'a PortableFrameworkRecord> {
        self.records
            .iter()
            .filter(|record| record.schema == "route_group")
    }

    /// Whether `name` is the class of `consumer`, or the one that holds it.
    fn names_consumer(&self, name: &str, consumer: &PortableFrameworkRecord) -> bool {
        names(name, consumer)
            || self.providers().any(|(_, class)| {
                class.target_kind == "class"
                    && names(name, class)
                    && class.target.package == consumer.target.package
                    && class.target_source.file == consumer.target_source.file
                    && class.target_source.start <= consumer.target_source.start
                    && class.target_source.end >= consumer.target_source.end
            })
    }

    fn listed_providers(
        &self,
        module: &'a PortableFrameworkRecord,
        field: &str,
    ) -> impl Iterator<Item = &'a str> {
        listed(module, field).flat_map(|name| {
            self.providers()
                .filter(move |(token, provider)| {
                    names(name, provider) || *token == name.split('|').next().unwrap_or(name)
                })
                .map(|(_, provider)| provider.target.id.as_str())
        })
    }

    fn listed_modules(
        &self,
        module: &'a PortableFrameworkRecord,
        field: &str,
    ) -> Vec<&'a PortableFrameworkRecord> {
        listed(module, field)
            .flat_map(|name| self.modules().filter(move |module| names(name, module)))
            .collect()
    }
}

fn base(token: &str) -> &str {
    token.split('<').next().unwrap_or(token)
}

fn text<'a>(record: &'a PortableFrameworkRecord, field: &str) -> Option<&'a str> {
    portable_component_field(&record.descriptor, field).and_then(portable_framework_string)
}

fn listed<'a>(
    record: &'a PortableFrameworkRecord,
    field: &str,
) -> impl Iterator<Item = &'a str> + use<'a> {
    let values = match portable_component_field(&record.descriptor, field) {
        Some(PortableFrameworkValue::Sequence(values)) => values.as_slice(),
        _ => &[],
    };
    values.iter().filter_map(portable_framework_string)
}

/// Whether an entry of a list names the declaration of `record`. The entry is
/// the name of a class, followed by its package and module when it is known.
fn names(entry: &str, record: &PortableFrameworkRecord) -> bool {
    let mut parts = entry.split('|');
    parts.next() == Some(record.target.declaration.as_str())
        && parts
            .next()
            .is_none_or(|package| package == "local" || package == record.target.package)
}
