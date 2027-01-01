//! Startup schedules for mutually exclusive source imports.
//!
//! Keep one checked initializer per source segment. Record import edges only
//! while loading a conditional provider. Replaying those edges for each arm
//! preserves first-use order even when the two providers share dependencies.
//! No module registry, branch flag or extra calls in ordinary startup code.

use super::*;

type Segment = (ModuleId, Range<usize>);
type Arms<T> = HashMap<DefinitionId, [Vec<T>; 2]>;

#[derive(Default)]
pub(super) struct Schedules {
    modules: HashSet<ModuleId>,
    arms: Arms<Segment>,
    // Retain the captured dependency edges until the local import pass.
    recipes: HashMap<ModuleId, Vec<Step>>,
    local: HashMap<ModuleId, Vec<Segment>>,
}

impl SourceGraph {
    pub(crate) fn guarded_initializer(&self, module: ModuleId) -> bool {
        self.guarded.modules.contains(&module)
    }

    pub(crate) fn guarded_helpers(
        &self,
        entry: bool,
        first: usize,
    ) -> (Arms<usize>, HashMap<ModuleId, Vec<usize>>) {
        if self.guarded.arms.is_empty() {
            return Default::default();
        }
        let ids = self
            .initializers(entry)
            .filter(|(id, range)| !self.is_ordered_script(*id, range))
            .zip(first..)
            .filter(|((module, _), _)| self.guarded_initializer(*module))
            .collect::<HashMap<_, _>>();
        let helpers = |parts: &[Segment]| parts.iter().map(|part| ids[part]).collect::<Vec<_>>();
        let arms = self
            .guarded
            .arms
            .iter()
            .map(|(&site, arms)| (site, arms.each_ref().map(|arm| helpers(arm))))
            .collect();
        let local = self
            .guarded
            .local
            .iter()
            .map(|(&id, parts)| (id, helpers(parts)))
            .collect();
        (arms, local)
    }
}

enum Step {
    Require(ModuleId),
    Run(Segment),
}

pub(super) struct Capture {
    first: ModuleId,
    current: Vec<Step>,
    recipes: HashMap<ModuleId, Vec<Step>>,
}

fn order(recipes: &HashMap<ModuleId, Vec<Step>>, root: ModuleId) -> Vec<Segment> {
    let mut done = HashSet::new();
    let mut order = Vec::new();
    let initial = Step::Require(root);
    let mut work = vec![&initial];
    while let Some(step) = work.pop() {
        match step {
            Step::Require(id) if done.insert(*id) => {
                if let Some(recipe) = recipes.get(id) {
                    work.extend(recipe.iter().rev());
                }
            }
            Step::Run(segment) => order.push(segment.clone()),
            Step::Require(_) => {}
        }
    }
    order
}

impl Schedules {
    pub(super) fn finish_local_imports(&mut self) {
        self.recipes = HashMap::new();
    }

    pub(super) fn use_local(&mut self, id: ModuleId) -> bool {
        if !self.recipes.contains_key(&id) {
            return false;
        }
        self.local
            .entry(id)
            .or_insert_with(|| order(&self.recipes, id));
        true
    }
}

struct Arm<'a> {
    provider: String,
    symbol: &'a str,
    name: &'a str,
}

impl Loader<'_> {
    pub(super) fn scheduled_conditionally(&self, id: ModuleId) -> bool {
        self.guarded.modules.contains(&id)
    }

    pub(super) fn schedule(&mut self, module: ModuleId, statements: Range<usize>) {
        if let Some(capture) = &mut self.capture {
            capture
                .current
                .push(Step::Run((module, statements.clone())));
        }
        self.initialization.push((module, statements));
    }

    pub(super) fn load_source(&mut self, name: &str, usage: ImportUse) -> Result<ModuleId, String> {
        self.require_provider(name, |loader| loader.resolve_source(name, usage))
    }

    /// Source-backed standard library helpers also run initializers.
    /// Both entry points must record an edge on a cache hit, otherwise
    /// the second arm could read a slot only the first arm initialized.
    pub(super) fn require_provider(
        &mut self,
        name: &str,
        load: impl FnOnce(&mut Self) -> Result<ModuleId, String>,
    ) -> Result<ModuleId, String> {
        if let Some(&id) = self.by_name.get(name)
            && self.scheduled_conditionally(id)
        {
            return Err(format!(
                "module {name:?} requires a conditional initializer at another import site"
            ));
        }
        let Some(capture) = &mut self.capture else {
            return load(self);
        };
        let parent = std::mem::take(&mut capture.current);
        let id = load(self)?;
        let capture = self.capture.as_mut().unwrap();
        let steps = std::mem::replace(&mut capture.current, parent);
        if id >= capture.first {
            capture.recipes.entry(id).or_insert(steps);
            capture.current.push(Step::Require(id));
        }
        Ok(id)
    }

    /// A child loaded by one arm must not become a fixed binding on its
    /// enclosing package. Explicit imports still pass through load_source.
    pub(super) fn conditional_child(&self, id: ModuleId) -> bool {
        self.capture.as_ref().is_some_and(|c| id >= c.first)
    }

    fn arm<'a>(&self, id: ModuleId, body: ast::Suite<'a>) -> Option<Arm<'a>> {
        let [item] = body.as_array()?;
        let import = item.as_import_from_stmt()?;
        let [alias] = import.names().as_array()?;
        if import.is_lazy() || import.module().is_none() || alias.name().as_str() == "*" {
            return None;
        }
        Some(Arm {
            provider: self.import_name(id, import).ok()?,
            symbol: alias.name().as_str(),
            name: alias.asname().unwrap_or_else(|| alias.name()).as_str(),
        })
    }

    fn imported_class(&self, target: ModuleId, symbol: &str) -> Option<DefinitionId> {
        let LocalProvider::Published(def) = self.published_binding(target, symbol)? else {
            return None;
        };
        (!self.loading.contains_key(&def.module)
            && self.modules[def.module]
                .parsed
                .suite()
                .at(def.statement)
                .is_class_def_stmt()
            && !self.session.needs_mutable_slot(def.module, symbol))
        .then_some(def)
    }

    pub(super) fn class_choice<'a>(
        &mut self,
        site: DefinitionId,
        statement: ast::Stmt<'a>,
        segment: &mut usize,
    ) -> Result<Option<(&'a str, [DefinitionId; 2])>, String> {
        let id = site.module;
        let Some(guard) = statement.as_if_stmt() else {
            return Ok(None);
        };
        let Some([otherwise]) = guard.elif_else_clauses().as_array() else {
            return Ok(None);
        };
        if otherwise.test().is_some()
            || !self.allow_imports
            || resolve_binding(&self.modules, id, guard.test())
                == Some(Binding::Intrinsic(Intrinsic::TypeChecking))
        {
            return Ok(None);
        }
        let (Some(a), Some(b)) = (self.arm(id, guard.body()), self.arm(id, otherwise.body()))
        else {
            return Ok(None);
        };
        if a.name != b.name || self.modules[id].bindings.contains_key(a.name) {
            return Ok(None);
        }
        let existing = |arm: &Arm<'_>| self.by_name.get(&arm.provider).copied();
        let targets = if let (Some(left), Some(right)) = (existing(&a), existing(&b)) {
            if self.scheduled_conditionally(left) || self.scheduled_conditionally(right) {
                return Ok(None);
            }
            [left, right]
        } else {
            if self.capture.is_some() {
                return Err("nested conditional module initialization is unsupported".into());
            }
            if *segment < site.statement {
                self.schedule(id, *segment..site.statement);
                *segment = site.statement;
            }
            self.loading.insert(id, statement.start());
            self.ordered_imports = true;
            let first = self.modules.len();
            self.capture = Some(Capture {
                first,
                current: Vec::new(),
                recipes: HashMap::new(),
            });
            let targets = [
                self.load_source(&a.provider, ImportUse::Named)?,
                self.load_source(&b.provider, ImportUse::Named)?,
            ];
            let capture = self.capture.take().unwrap();
            if self.modules[first..]
                .iter()
                .any(|m| m.archive.is_some() || m.is_package)
            {
                return Err(
                    "conditional imports require an initialized package and source providers"
                        .into(),
                );
            }
            self.guarded
                .arms
                .insert(site, targets.map(|id| order(&capture.recipes, id)));
            self.guarded.recipes.extend(capture.recipes);
            self.guarded.modules.extend(first..self.modules.len());
            targets
        };
        let (Some(left), Some(right)) = (
            self.imported_class(targets[0], a.symbol),
            self.imported_class(targets[1], b.symbol),
        ) else {
            if self.guarded.arms.contains_key(&site) {
                return Err("conditional imports require two fixed class definitions".into());
            }
            return Ok(None);
        };
        Ok(Some((a.name, [left, right])))
    }
}
