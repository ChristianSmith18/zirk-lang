//! Makes sure that a module sees the types of a package the way the package
//! compiled them.
//!
//! A program reads the interface of a package, not its code, and lays out the
//! objects it creates from there. The code of the package finds each field and
//! each method by its position, so both sides need the same ones in the same
//! order. Any difference is refused here instead of being found at run time.

use std::collections::HashMap;

use zirk_ir::{ContractTable, Function, IrType, Module, ObjectField};

use crate::driver::PortablePackageLink;
use crate::precompiled::{instance_of, layout_key, type_key};
use crate::program_types::written_name;

/// The types of one list that `package` declares, by their module and name.
fn of_package<'a>(
    package: &str,
    origins: &'a [String],
    names: impl Iterator<Item = &'a String>,
) -> HashMap<(&'a str, String), usize> {
    let prefix = format!("{package}/");
    (origins.iter().zip(names).enumerate())
        .filter(|(_, (origin, _))| origin.starts_with(&prefix))
        .map(|(at, (origin, name))| ((origin.as_str(), written_name(Some(origin), name)), at))
        .collect()
}

/// Checks every type that `module` takes from `packages`.
pub(crate) fn join(module: &mut Module, packages: &[&PortablePackageLink]) -> Result<(), String> {
    for package in packages {
        let own = &package.module;
        let refuse = |name: &str| {
            format!(
                "`{name}` is not the same in the interface of `{}` and in its code; build the package again with this version of Zirk",
                package.package
            )
        };

        let names = |module: &Module| {
            let contracts = module.contracts.iter().map(|it| it.name.clone()).collect();
            let enums = module.enums.iter().map(|it| it.name.clone()).collect();
            let objects = module.objects.iter().map(|it| it.name.clone()).collect();
            let all: [Vec<String>; 3] = [objects, contracts, enums];
            all
        };
        let (seen_names, own_names) = (names(module), names(own));
        let pairs = |of: usize, seen: &[String], made: &[String]| -> Result<Vec<_>, String> {
            let made = of_package(&package.package, made, own_names[of].iter());
            let mut found = Vec::new();
            for (key, at) in of_package(&package.package, seen, seen_names[of].iter()) {
                match made.get(&key) {
                    // Each module counts its own instances of a generic type.
                    // They are compared where a field or a function has one.
                    _ if instance_of(&key.1).is_some() => {}
                    Some(&made) => found.push((key.1, at, made)),
                    None => return Err(refuse(&key.1)),
                }
            }
            found.sort();
            Ok(found)
        };

        let objects = pairs(0, &module.origins.objects, &own.origins.objects)?;
        for (name, seen, made) in &objects {
            let (seen, made) = (&module.objects[*seen], &own.objects[*made]);
            let is_same = fields(module, &seen.fields) == fields(own, &made.fields)
                && same_methods(&seen.methods, &made.methods)
                && same_tables(module, &seen.contracts, own, &made.contracts);
            if !is_same {
                return Err(refuse(name));
            }
        }
        for (name, seen, made) in pairs(1, &module.origins.contracts, &own.origins.contracts)? {
            if module.contracts[seen].methods != own.contracts[made].methods {
                return Err(refuse(&name));
            }
        }
        for (name, seen, made) in pairs(2, &module.origins.enums, &own.origins.enums)? {
            let (seen, made) = (&module.enums[seen], &own.enums[made]);
            if seen.variants != made.variants
                || fields(module, &seen.fields) != fields(own, &made.fields)
            {
                return Err(refuse(&name));
            }
        }

        // What its decorators say about a field is not in the interface.
        for (_, seen, made) in objects {
            let fields = module.objects[seen].fields.iter_mut();
            for (seen, made) in fields.zip(&own.objects[made].fields) {
                seen.unlisted = made.unlisted;
                seen.json_name.clone_from(&made.json_name);
            }
        }
    }
    Ok(())
}

/// Checks that the function of a package that `seen` is linked to takes and
/// returns what `seen` says.
pub(crate) fn same_signature(
    module: &Module,
    seen: &Function,
    packages: &[&PortablePackageLink],
    linked: &str,
) -> Result<(), String> {
    let signature = |module: &Module, function: &Function| {
        (function.params.iter())
            .map(|slot| function.slot(*slot).map(|slot| slot.ty))
            .chain([Some(function.return_type)])
            .map(|ty| ty.map(|ty| layout_key(module, ty)))
            .collect::<Option<Vec<_>>>()
    };
    let name = linked.strip_prefix("zk_").unwrap_or(linked);
    let made = packages.iter().find_map(|package| {
        let made = package.module.functions.iter().find(|it| it.name == name)?;
        Some((package, signature(&package.module, made)?))
    });
    match made {
        Some((_, made)) if signature(module, seen).as_ref() == Some(&made) => Ok(()),
        Some((package, _)) => Err(format!(
            "`{}` is not the same in the interface of `{}` and in its code; build the package again with this version of Zirk",
            seen.name, package.package
        )),
        None => Err(format!("no package has the code of `{}`", seen.name)),
    }
}

fn fields<'a>(module: &Module, fields: &'a [ObjectField]) -> Vec<(&'a str, String)> {
    (fields.iter())
        .map(|field| (field.name.as_str(), layout_key(module, field.ty)))
        .collect()
}

/// Whether two tables have the same methods in the same places. The rest of a
/// symbol says which module has the function, and each module fills the places
/// that it does not call.
fn same_methods(seen: &[String], made: &[String]) -> bool {
    let name = |symbol: &str| symbol.rsplit('$').next().map(str::to_owned);
    seen.len() == made.len()
        && seen.iter().zip(made).all(|(seen, made)| {
            zirk_ir::is_unreachable_method(seen)
                || zirk_ir::is_unreachable_method(made)
                || name(seen) == name(made)
        })
}

fn same_tables(
    seen_in: &Module,
    seen: &[ContractTable],
    made_in: &Module,
    made: &[ContractTable],
) -> bool {
    let name =
        |module: &Module, table: &ContractTable| type_key(module, IrType::Contract(table.contract));
    seen.len() == made.len()
        && seen.iter().all(|seen| {
            (made.iter())
                .find(|made| name(made_in, made) == name(seen_in, seen))
                .is_some_and(|made| same_methods(&seen.methods, &made.methods))
        })
}
