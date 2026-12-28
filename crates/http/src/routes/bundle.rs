use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;

use ferrum_config::{ModuleConfig, Settings};
use ferrum_kernel::{ModuleDescriptor, ModuleId};

use crate::ServerError;
use crate::endpoint::Endpoint;

pub(crate) type ConfigValidator =
    Arc<dyn Fn(Option<&ModuleConfig>) -> Result<(), ServerError> + Send + Sync>;
pub(crate) type TypedConfig = Arc<dyn Any + Send + Sync>;
pub(crate) type TypedConfigLoader =
    Arc<dyn Fn(Option<&ModuleConfig>) -> Result<TypedConfig, ServerError> + Send + Sync>;

/// 封裝模組描述、端點、選配設定驗證器與強型別設定載入器的組裝單位，支援設定熱重載前驗證與快取。
pub struct ModuleBundle {
    descriptor: ModuleDescriptor,
    endpoints: Vec<Endpoint>,
    validator: Option<ConfigValidator>,
    typed_loader: Option<TypedConfigLoader>,
}

impl ModuleBundle {
    /// 建立模組組裝單位，預設不附帶自訂設定驗證器或強型別設定載入器。
    pub fn new(
        descriptor: ModuleDescriptor,
        endpoints: impl IntoIterator<Item = Endpoint>,
    ) -> Self {
        Self {
            descriptor,
            endpoints: endpoints.into_iter().collect(),
            validator: None,
            typed_loader: None,
        }
    }

    /// 掛載在啟動與熱重載前執行的模組設定驗證器。驗證失敗將拒絕整批設定切換。
    pub fn with_config_validator<F>(mut self, validator: F) -> Self
    where
        F: Fn(Option<&ModuleConfig>) -> Result<(), ServerError> + Send + Sync + 'static,
    {
        self.validator = Some(Arc::new(validator));
        self
    }

    /// 掛載於啟動、檢查與熱重載前執行的強型別設定載入器。
    ///
    /// 每次設定世代只會執行一次載入器並快取結果於路由政策中，處理器可透過
    /// [`crate::RequestContext::typed_config`] 零反序列化讀取。載入失敗將拒絕整批變更。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// use ferrum_http::{Application, ModuleBundle, ModuleConfig};
    /// use ferrum_kernel::{ModuleDescriptor, Version};
    /// let descriptor = ModuleDescriptor::new("demo".parse()?, "範例", Version::new(1, 0, 0), "示範")?;
    /// let bundle = ModuleBundle::new(descriptor, []).with_typed_config(|section: Option<&ModuleConfig>| {
    ///     Ok(section.is_some())
    /// });
    /// let app = Application::default().register_module(bundle)?;
    /// assert_eq!(app.module_count(), 1);
    /// # Ok(())
    /// # }
    /// ```
    pub fn with_typed_config<C, F>(mut self, loader: F) -> Self
    where
        C: Send + Sync + 'static,
        F: Fn(Option<&ModuleConfig>) -> Result<C, ServerError> + Send + Sync + 'static,
    {
        self.typed_loader = Some(Arc::new(move |section| {
            let parsed = loader(section)?;
            Ok(Arc::new(parsed) as TypedConfig)
        }));
        self
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        ModuleDescriptor,
        Vec<Endpoint>,
        Option<ConfigValidator>,
        Option<TypedConfigLoader>,
    ) {
        (
            self.descriptor,
            self.endpoints,
            self.validator,
            self.typed_loader,
        )
    }
}

pub(crate) fn validate_enabled_modules(
    settings: &Settings,
    validators: &BTreeMap<ModuleId, ConfigValidator>,
) -> Result<(), ServerError> {
    for id in settings.enabled() {
        if let Some(validate) = validators.get(id) {
            validate(settings.module_section(id).as_ref())?;
        }
    }
    Ok(())
}

pub(crate) fn load_typed_configs(
    settings: &Settings,
    loaders: &BTreeMap<ModuleId, TypedConfigLoader>,
) -> Result<BTreeMap<ModuleId, TypedConfig>, ServerError> {
    let mut configs = BTreeMap::new();
    for id in settings.enabled() {
        if let Some(load) = loaders.get(id) {
            let parsed = load(settings.module_section(id).as_ref())?;
            configs.insert(id.clone(), parsed);
        }
    }
    Ok(configs)
}

pub(crate) fn collect_module_configs(settings: &Settings) -> BTreeMap<ModuleId, Arc<ModuleConfig>> {
    settings
        .enabled()
        .filter_map(|id| {
            settings
                .module_section(id)
                .map(|section| (id.clone(), Arc::new(section)))
        })
        .collect()
}
