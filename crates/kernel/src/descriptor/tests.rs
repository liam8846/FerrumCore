use super::*;
use crate::Cardinality;

const V1: Version = Version::new(1, 0, 0);

fn module() -> Result<ModuleDescriptor, KernelError> {
    ModuleDescriptor::new("user".parse()?, "帳號", V1, "管理帳號")
}

#[test]
fn description_is_available_before_initialization() -> Result<(), KernelError> {
    let module = module()?;
    assert_eq!(module.id().as_str(), "user");
    assert_eq!(module.name(), "帳號");
    assert_eq!(module.version(), V1);
    assert_eq!(module.description(), "管理帳號");
    assert_eq!(module.offers().len(), 0);
    assert_eq!(module.requirements().len(), 0);
    for (name, description) in [("", "資料"), (" 帳號 ", "  "), ("\t", "管理帳號")] {
        assert_eq!(
            ModuleDescriptor::new("user".parse()?, name, V1, description),
            Err(KernelError::MissingMetadata)
        );
    }
    Ok(())
}

#[test]
fn duplicate_offers_preserve_the_original_version_and_order() -> Result<(), KernelError> {
    let mut module = module()?;
    for name in ["z", "a"] {
        module.provide(Capability {
            id: name.parse()?,
            version: V1,
        })?;
    }
    assert_eq!(
        module.provide(Capability {
            id: "z".parse()?,
            version: Version::new(2, 0, 0)
        }),
        Err(KernelError::DuplicateOffer)
    );
    let actual: Vec<_> = module
        .offers()
        .map(|c| (c.id.as_str(), c.version))
        .collect();
    assert_eq!(actual, [("a", V1), ("z", V1)]);
    Ok(())
}

#[test]
fn repeated_requirements_cannot_change_cardinality() -> Result<(), KernelError> {
    let mut module = module()?;
    let capability = Capability {
        id: "account.read".parse()?,
        version: V1,
    };
    module.require(Requirement {
        capability: capability.clone(),
        cardinality: Cardinality::Required,
    })?;
    let alternative = Requirement {
        capability,
        cardinality: Cardinality::Optional,
    };
    assert_eq!(
        module.require(alternative),
        Err(KernelError::DuplicateRequirement)
    );
    assert_eq!(
        module
            .requirements()
            .map(|r| r.cardinality)
            .collect::<Vec<_>>(),
        [Cardinality::Required]
    );
    Ok(())
}
