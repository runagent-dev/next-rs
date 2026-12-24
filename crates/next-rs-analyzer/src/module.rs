//! The facts of one module: its directive, segment config, imports, exports, components and the
//! code that no compiled tier can run. No I/O and no other module: `graph` connects them.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use oxc::allocator::Allocator;
use oxc::ast::ast::{
    Argument, BindingIdentifier, BindingPattern, BindingProperty, CallExpression, Class,
    Declaration, ExportDefaultDeclarationKind, Expression, Function, FunctionBody,
    IdentifierReference, ImportDeclaration, ImportDeclarationSpecifier, ImportExpression,
    JSXElementName, JSXFragment, JSXOpeningElement, NewExpression, ObjectPropertyKind, Program,
    Statement, StaticMemberExpression, StringLiteral, TSType, TSTypeAnnotation, VariableDeclarator,
    WithStatement,
};
use oxc::ast_visit::{Visit, walk};
use oxc::parser::Parser;
use oxc::semantic::{Scoping, SemanticBuilder};
use oxc::span::{GetSpan, SourceType, Span};
use oxc::syntax::scope::ScopeFlags;

/// What the compiled renderer supports of `react`: the first set of docs/prd.md "Compiled
/// renderer", plus effects (they never run on the server) and the APIs that only shape the tree.
const SUPPORTED_REACT: [&str; 20] = [
    "useState",
    "useReducer",
    "useMemo",
    "useCallback",
    "useContext",
    "useRef",
    "useId",
    "useEffect",
    "useLayoutEffect",
    "useInsertionEffect",
    "useImperativeHandle",
    "useDebugValue",
    "createContext",
    "startTransition",
    "cache",
    "Fragment",
    "Suspense",
    "StrictMode",
    "Profiler",
    "default",
];

/// Something at a line of the module.
#[derive(Debug, Clone)]
pub struct Finding {
    pub line: u32,
    pub message: String,
}

#[derive(Debug)]
pub struct Import {
    pub specifier: String,
    pub line: u32,
}

/// Where an exported name comes from.
#[derive(Debug, Clone)]
pub enum Export {
    Local(String),
    From { specifier: String, name: String },
}

/// A component or a hook: a top-level function, class or wrapped function.
#[derive(Debug)]
pub struct Unit {
    pub line: u32,
    pub is_hook: bool,
    pub has_jsx: bool,
    /// Why it stays ordinary React.
    pub blockers: Vec<Finding>,
    /// The hooks it calls that are not React's own, by local name.
    pub hooks: Vec<(String, u32)>,
}

/// The value of `export const revalidate`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Revalidate {
    Never,
    Seconds(f64),
}

/// The route segment config that decides rendering, each with its line.
#[derive(Debug, Default)]
pub struct Config {
    pub runtime: Option<(String, u32)>,
    pub dynamic: Option<(String, u32)>,
    pub revalidate: Option<(Revalidate, u32)>,
}

#[derive(Debug, Default)]
pub struct Module {
    pub is_client: bool,
    /// The module starts with `'use server'`: its exports are Server Actions.
    pub is_actions: bool,
    pub config: Config,
    pub imports: Vec<Import>,
    /// Local name to (specifier, imported name). `*` is the namespace.
    pub imported: HashMap<String, (String, String)>,
    pub exports: BTreeMap<String, Export>,
    pub star_exports: Vec<String>,
    pub units: BTreeMap<String, Unit>,
    /// Calls that make a render dynamic (`cookies()`, an uncached `fetch`, ...).
    pub dynamic: Vec<Finding>,
    /// The module reads the `searchParams` prop; it counts only in a page file.
    pub search_params: Option<u32>,
    /// Code that needs a JavaScript engine.
    pub not_native: Vec<Finding>,
    pub parse_error: Option<Finding>,
}

/// Reads the facts of `source`. A module that does not parse has only `parse_error`.
pub fn read(path: &Path, source: &str) -> Module {
    let allocator = Allocator::default();
    // `.js` files may hold JSX, as Next.js allows.
    let source_type = SourceType::from_path(path).unwrap_or_default();
    let source_type = if source_type.is_javascript() {
        source_type.with_jsx(true)
    } else {
        source_type
    };
    let parsed = Parser::new(&allocator, source, source_type).parse();
    if let Some(error) = parsed.diagnostics.iter().next() {
        return Module {
            parse_error: Some(Finding {
                line: 0,
                message: format!("does not parse: {error}"),
            }),
            ..Module::default()
        };
    }
    let program = parsed.program;
    let semantic = SemanticBuilder::new().build(&program).semantic;
    let mut reader = Reader {
        lines: Lines::new(source),
        module: Module::default(),
    };
    reader.program(&program, semantic.scoping());
    reader.module
}

/// The value of a string literal; empty for one that is not valid UTF-8 (a lone surrogate).
fn text<'s>(literal: &'s StringLiteral<'_>) -> &'s str {
    literal.value.as_str().unwrap_or_default()
}

/// Byte offset to 1-based line.
struct Lines(Vec<u32>);

impl Lines {
    fn new(source: &str) -> Self {
        Self(
            source
                .bytes()
                .zip(0u32..)
                .filter_map(|(b, i)| (b == b'\n').then_some(i))
                .collect(),
        )
    }

    fn of(&self, span: Span) -> u32 {
        let before = self.0.partition_point(|&newline| newline < span.start);
        u32::try_from(before).unwrap_or(u32::MAX - 1) + 1
    }
}

struct Reader {
    lines: Lines,
    module: Module,
}

impl Reader {
    fn program(&mut self, program: &Program<'_>, scoping: &Scoping) {
        for directive in &program.directives {
            match text(&directive.expression) {
                "use client" => self.module.is_client = true,
                "use server" => self.module.is_actions = true,
                _ => {}
            }
        }
        // Imports first: units look up what their names mean.
        for statement in &program.body {
            self.imports(statement, scoping);
        }
        for statement in &program.body {
            self.statement(statement);
        }
        let mut code = CodeVisitor {
            lines: &self.lines,
            module: &mut self.module,
        };
        code.visit_program(program);
    }

    fn imports(&mut self, statement: &Statement<'_>, scoping: &Scoping) {
        match statement {
            Statement::ImportDeclaration(import) => self.import(import, scoping),
            Statement::ExportFromDeclaration(export) if !export.export_kind.is_type() => {
                let specifier = text(&export.source).to_owned();
                let mut any = export.specifiers.is_empty();
                for s in export
                    .specifiers
                    .iter()
                    .filter(|s| !s.export_kind.is_type())
                {
                    any = true;
                    self.module.exports.insert(
                        s.exported.name().to_string(),
                        Export::From {
                            specifier: specifier.clone(),
                            name: s.local.name().to_string(),
                        },
                    );
                }
                if any {
                    self.push_import(specifier, export.span);
                }
            }
            Statement::ExportAllDeclaration(export) if !export.export_kind.is_type() => {
                let specifier = text(&export.source).to_owned();
                if let Some(name) = &export.exported {
                    self.module.exports.insert(
                        name.name().to_string(),
                        Export::From {
                            specifier: specifier.clone(),
                            name: "*".to_owned(),
                        },
                    );
                } else {
                    self.module.star_exports.push(specifier.clone());
                }
                self.push_import(specifier, export.span);
            }
            _ => {}
        }
    }

    fn push_import(&mut self, specifier: String, span: Span) {
        let line = self.lines.of(span);
        self.module.imports.push(Import { specifier, line });
    }

    /// An import whose names are used only as types leaves no code, as in the SWC TypeScript
    /// transform that Next.js runs. `import 'x'` and `import {} from 'x'` stay.
    fn import(&mut self, import: &ImportDeclaration<'_>, scoping: &Scoping) {
        if import.import_kind.is_type() {
            return;
        }
        let specifier = text(&import.source).to_owned();
        let specifiers = || import.specifiers.iter().flatten();
        let is_value = |local: &BindingIdentifier<'_>| {
            local.symbol_id.get().is_none_or(|symbol| {
                scoping
                    .get_resolved_references(symbol)
                    .any(oxc::semantic::Reference::is_value)
            })
        };
        let mut any = specifiers().next().is_none();
        for s in specifiers() {
            let (local, imported) = match s {
                ImportDeclarationSpecifier::ImportSpecifier(s) if s.import_kind.is_type() => {
                    continue;
                }
                ImportDeclarationSpecifier::ImportSpecifier(s) => {
                    (&s.local, s.imported.name().to_string())
                }
                ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => {
                    (&s.local, "default".to_owned())
                }
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => {
                    (&s.local, "*".to_owned())
                }
            };
            if is_value(local) {
                any = true;
                self.module
                    .imported
                    .insert(local.name.to_string(), (specifier.clone(), imported));
            }
        }
        if any {
            self.push_import(specifier, import.span);
        }
    }

    fn statement(&mut self, statement: &Statement<'_>) {
        match statement {
            Statement::FunctionDeclaration(f) => self.function(f, None),
            Statement::ClassDeclaration(c) => self.class(c, None),
            Statement::VariableDeclaration(v) => {
                for d in &v.declarations {
                    self.variable(d);
                }
            }
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::FunctionDeclaration(f) => {
                    self.export_binding(f.id.as_ref());
                    self.function(f, None);
                }
                Declaration::ClassDeclaration(c) => {
                    self.export_binding(c.id.as_ref());
                    self.class(c, None);
                }
                Declaration::VariableDeclaration(v) => {
                    for d in &v.declarations {
                        if let BindingPattern::BindingIdentifier(id) = &d.id {
                            self.export_binding(Some(id));
                            self.config(&id.name, d.init.as_ref(), self.lines.of(d.span));
                        }
                        self.variable(d);
                    }
                }
                _ => {}
            },
            Statement::ExportNamedDeclaration(export) if !export.export_kind.is_type() => {
                for s in export
                    .specifiers
                    .iter()
                    .filter(|s| !s.export_kind.is_type())
                {
                    let local = s.local.name().to_string();
                    let target = match self.module.imported.get(&local) {
                        Some((specifier, name)) => Export::From {
                            specifier: specifier.clone(),
                            name: name.clone(),
                        },
                        None => Export::Local(local),
                    };
                    self.module
                        .exports
                        .insert(s.exported.name().to_string(), target);
                }
            }
            Statement::ExportDefaultDeclaration(export) => {
                let local = match &export.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        self.function(f, Some("default"));
                        f.id.as_ref().map(|id| id.name.to_string())
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        self.class(c, Some("default"));
                        c.id.as_ref().map(|id| id.name.to_string())
                    }
                    other => match other.as_expression() {
                        Some(Expression::Identifier(id)) => Some(id.name.to_string()),
                        Some(expression) => {
                            self.expression("default", expression, export.span);
                            None
                        }
                        None => return,
                    },
                };
                let local = local.unwrap_or_else(|| "default".to_owned());
                let target = match self.module.imported.get(&local) {
                    Some((specifier, name)) => Export::From {
                        specifier: specifier.clone(),
                        name: name.clone(),
                    },
                    None => Export::Local(local),
                };
                self.module.exports.insert("default".to_owned(), target);
            }
            _ => {}
        }
    }

    fn export_binding(&mut self, id: Option<&BindingIdentifier<'_>>) {
        if let Some(id) = id {
            let name = id.name.to_string();
            self.module
                .exports
                .insert(name.clone(), Export::Local(name));
        }
    }

    /// `extractExportedConstValue`, for the keys that matter here.
    fn config(&mut self, name: &str, init: Option<&Expression<'_>>, line: u32) {
        let Some(init) = init.map(Expression::get_inner_expression) else {
            return;
        };
        let config = &mut self.module.config;
        match (name, init) {
            ("runtime", Expression::StringLiteral(s)) => {
                config.runtime = Some((text(s).to_owned(), line));
            }
            ("dynamic", Expression::StringLiteral(s)) => {
                config.dynamic = Some((text(s).to_owned(), line));
            }
            ("revalidate", Expression::NumericLiteral(n)) => {
                config.revalidate = Some((Revalidate::Seconds(n.value), line));
            }
            ("revalidate", Expression::BooleanLiteral(b)) if !b.value => {
                config.revalidate = Some((Revalidate::Never, line));
            }
            // Pages Router: `export const config = { runtime: 'edge' }`.
            ("config", Expression::ObjectExpression(object)) => {
                for property in &object.properties {
                    if let ObjectPropertyKind::ObjectProperty(p) = property
                        && p.key.is_specific_static_name("runtime")
                        && let Expression::StringLiteral(s) = &p.value
                    {
                        config.runtime = Some((text(s).to_owned(), line));
                    }
                }
            }
            _ => {}
        }
    }

    fn variable(&mut self, declarator: &VariableDeclarator<'_>) {
        if let (BindingPattern::BindingIdentifier(id), Some(init)) =
            (&declarator.id, &declarator.init)
        {
            self.expression(&id.name, init, declarator.span);
        }
    }

    fn function(&mut self, function: &Function<'_>, fallback: Option<&str>) {
        let name = function.id.as_ref().map(|id| id.name.as_str()).or(fallback);
        if let (Some(name), Some(_)) = (name, &function.body) {
            let unit = self.unit(name, function.span, |v| {
                v.visit_function(function, ScopeFlags::Function);
            });
            self.add_unit(name, unit);
        }
    }

    fn class(&mut self, class: &Class<'_>, fallback: Option<&str>) {
        let name = class.id.as_ref().map(|id| id.name.as_str()).or(fallback);
        let is_component = class
            .heritage
            .as_ref()
            .is_some_and(|h| self.is_react_class(&h.expression));
        if let (Some(name), true) = (name, is_component) {
            let line = self.lines.of(class.span);
            self.add_unit(
                name,
                Unit {
                    line,
                    is_hook: false,
                    has_jsx: true,
                    blockers: vec![Finding {
                        line,
                        message: format!("`{name}` is a class component"),
                    }],
                    hooks: Vec::new(),
                },
            );
        }
    }

    fn is_react_class(&self, super_class: &Expression<'_>) -> bool {
        let is_component = |name: &str| matches!(name, "Component" | "PureComponent");
        match super_class {
            Expression::Identifier(id) => {
                matches!(self.module.imported.get(id.name.as_str()),
                    Some((from, name)) if from == "react" && is_component(name))
            }
            Expression::StaticMemberExpression(m) => is_component(&m.property.name),
            _ => false,
        }
    }

    /// `const X = <expression>` and `export default <expression>`: a function, or a call that
    /// wraps one (`memo(...)`, `forwardRef(...)`, `withAuth(...)`).
    fn expression(&mut self, name: &str, expression: &Expression<'_>, span: Span) {
        match expression.get_inner_expression() {
            inner
            @ (Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) => {
                let unit = self.unit(name, span, |v| v.visit_expression(inner));
                self.add_unit(name, unit);
            }
            Expression::ClassExpression(c) => self.class(c, Some(name)),
            Expression::CallExpression(call)
                if call.arguments.iter().any(|a| {
                    a.as_expression().is_some_and(|e| {
                        matches!(
                            e.get_inner_expression(),
                            Expression::ArrowFunctionExpression(_)
                                | Expression::FunctionExpression(_)
                        )
                    })
                }) =>
            {
                let mut unit = self.unit(name, span, |v| v.visit_call_expression(call));
                let wrapper = match &call.callee {
                    Expression::Identifier(id) => id.name.as_str(),
                    Expression::StaticMemberExpression(m) => m.property.name.as_str(),
                    _ => "a call",
                };
                unit.blockers.insert(
                    0,
                    Finding {
                        line: unit.line,
                        message: format!("`{name}` is wrapped by `{wrapper}`"),
                    },
                );
                self.add_unit(name, unit);
            }
            _ => {}
        }
    }

    fn unit(&self, name: &str, span: Span, visit: impl FnOnce(&mut UnitVisitor<'_>)) -> Unit {
        let mut visitor = UnitVisitor {
            name,
            lines: &self.lines,
            module: &self.module,
            unit: Unit {
                line: self.lines.of(span),
                is_hook: is_hook_name(name),
                has_jsx: false,
                blockers: Vec::new(),
                hooks: Vec::new(),
            },
        };
        visit(&mut visitor);
        visitor.unit
    }

    fn add_unit(&mut self, name: &str, unit: Unit) {
        self.module.units.insert(name.to_owned(), unit);
    }
}

/// `use` followed by an upper-case letter, as the React lint rule names hooks.
fn is_hook_name(name: &str) -> bool {
    name.strip_prefix("use")
        .and_then(|rest| rest.chars().next())
        .is_some_and(char::is_uppercase)
}

/// Looks inside one component or hook.
struct UnitVisitor<'m> {
    name: &'m str,
    lines: &'m Lines,
    module: &'m Module,
    unit: Unit,
}

impl UnitVisitor<'_> {
    fn react_api(&mut self, api: &str, span: Span) {
        if SUPPORTED_REACT.contains(&api) {
            return;
        }
        let message = format!("`{}` uses React's `{api}`", self.name);
        if !self.unit.blockers.iter().any(|b| b.message == message) {
            let line = self.lines.of(span);
            self.unit.blockers.push(Finding { line, message });
        }
    }

    /// `object` is the default or namespace import of `react`.
    fn is_react(&self, object: &str) -> bool {
        matches!(self.module.imported.get(object),
            Some((from, name)) if from == "react" && (name == "default" || name == "*"))
    }
}

impl<'a> Visit<'a> for UnitVisitor<'_> {
    // Types are erased.
    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
    fn visit_ts_type_annotation(&mut self, _: &TSTypeAnnotation<'a>) {}

    fn visit_jsx_opening_element(&mut self, element: &JSXOpeningElement<'a>) {
        self.unit.has_jsx = true;
        if let JSXElementName::MemberExpression(member) = &element.name
            && let Some(object) = member.get_identifier()
            && self.is_react(&object.name)
        {
            self.react_api(&member.property.name, member.span);
        }
        walk::walk_jsx_opening_element(self, element);
    }

    fn visit_jsx_fragment(&mut self, fragment: &JSXFragment<'a>) {
        self.unit.has_jsx = true;
        walk::walk_jsx_fragment(self, fragment);
    }

    fn visit_identifier_reference(&mut self, id: &IdentifierReference<'a>) {
        if let Some((from, name)) = self.module.imported.get(id.name.as_str())
            && from == "react"
            && name != "*"
        {
            let name = name.clone();
            self.react_api(&name, id.span);
        }
    }

    fn visit_static_member_expression(&mut self, member: &StaticMemberExpression<'a>) {
        if let Expression::Identifier(object) = &member.object
            && self.is_react(&object.name)
        {
            self.react_api(&member.property.name, member.span);
        }
        walk::walk_static_member_expression(self, member);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Expression::Identifier(callee) = &call.callee
            && is_hook_name(&callee.name)
            && !matches!(self.module.imported.get(callee.name.as_str()), Some((from, _)) if from == "react")
        {
            let line = self.lines.of(call.span);
            self.unit.hooks.push((callee.name.to_string(), line));
        }
        walk::walk_call_expression(self, call);
    }
}

/// Looks at all code of the module: dynamic APIs, Server Actions, and what needs an engine.
struct CodeVisitor<'m> {
    lines: &'m Lines,
    module: &'m mut Module,
}

impl CodeVisitor<'_> {
    fn not_native(&mut self, span: Span, message: impl Into<String>) {
        let line = self.lines.of(span);
        self.module.not_native.push(Finding {
            line,
            message: message.into(),
        });
    }

    fn dynamic(&mut self, span: Span, message: impl Into<String>) {
        let line = self.lines.of(span);
        self.module.dynamic.push(Finding {
            line,
            message: message.into(),
        });
    }

    fn is_action(body: Option<&FunctionBody<'_>>) -> bool {
        body.is_some_and(|b| {
            b.directives
                .iter()
                .any(|d| text(&d.expression) == "use server")
        })
    }

    /// `fetch(url, { cache: 'no-store' })` or `{ next: { revalidate: 0 } }`: `patchFetch` then
    /// makes the render dynamic.
    fn uncached_fetch(call: &CallExpression<'_>) -> bool {
        let Some(Expression::ObjectExpression(init)) =
            call.arguments.get(1).and_then(Argument::as_expression)
        else {
            return false;
        };
        init.properties.iter().any(|property| {
            let ObjectPropertyKind::ObjectProperty(p) = property else {
                return false;
            };
            match &p.value {
                Expression::StringLiteral(s) if p.key.is_specific_static_name("cache") => {
                    matches!(text(s), "no-store" | "no-cache")
                }
                Expression::ObjectExpression(next) if p.key.is_specific_static_name("next") => {
                    next.properties.iter().any(|n| {
                        matches!(n, ObjectPropertyKind::ObjectProperty(n)
                            if n.key.is_specific_static_name("revalidate")
                                && matches!(&n.value, Expression::NumericLiteral(v) if v.value == 0.0))
                    })
                }
                _ => false,
            }
        })
    }

    fn module_call(&mut self, specifier: Option<&Expression<'_>>, span: Span, what: &str) {
        match specifier {
            Some(Expression::StringLiteral(s)) => {
                let line = self.lines.of(span);
                self.module.imports.push(Import {
                    specifier: text(s).to_owned(),
                    line,
                });
            }
            _ => self.not_native(span, format!("calls `{what}` with a computed name")),
        }
    }
}

impl<'a> Visit<'a> for CodeVisitor<'_> {
    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
    fn visit_ts_type_annotation(&mut self, _: &TSTypeAnnotation<'a>) {}

    fn visit_function(&mut self, function: &Function<'a>, flags: ScopeFlags) {
        // A Server Action does not run during a render, so its calls do not count.
        if Self::is_action(function.body.as_deref()) {
            self.not_native(function.span, "defines a Server Action");
        } else {
            walk::walk_function(self, function, flags);
        }
    }

    fn visit_function_body(&mut self, body: &FunctionBody<'a>) {
        if Self::is_action(Some(body)) {
            self.not_native(body.span, "defines a Server Action");
        } else {
            walk::walk_function_body(self, body);
        }
    }

    fn visit_binding_property(&mut self, property: &BindingProperty<'a>) {
        if property.key.is_specific_static_name("searchParams") {
            let line = self.lines.of(property.span);
            self.module.search_params.get_or_insert(line);
        }
        walk::walk_binding_property(self, property);
    }

    fn visit_static_member_expression(&mut self, member: &StaticMemberExpression<'a>) {
        if let Expression::Identifier(object) = &member.object {
            if object.name == "props" && member.property.name == "searchParams" {
                let line = self.lines.of(member.span);
                self.module.search_params.get_or_insert(line);
            }
            if object.name == "process" && member.property.name != "env" {
                let message = format!("uses `process.{}`", member.property.name);
                self.not_native(member.span, message);
            }
        }
        walk::walk_static_member_expression(self, member);
    }

    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        if let Expression::Identifier(callee) = &call.callee {
            let name = callee.name.as_str();
            let imported = self.module.imported.get(name).cloned();
            match (name, imported) {
                (_, Some((from, api)))
                    if matches!(
                        (from.as_str(), api.as_str()),
                        ("next/headers", "cookies" | "headers")
                            | ("next/server", "connection")
                            | ("next/cache", "unstable_noStore")
                    ) =>
                {
                    self.dynamic(call.span, format!("calls `{api}()`"));
                }
                ("fetch", None) if Self::uncached_fetch(call) => {
                    self.dynamic(call.span, "calls `fetch` without the cache");
                }
                ("eval", None) => self.not_native(call.span, "calls `eval`"),
                ("require", None) => {
                    let specifier = call.arguments.first().and_then(Argument::as_expression);
                    self.module_call(specifier, call.span, "require");
                }
                _ => {}
            }
        }
        walk::walk_call_expression(self, call);
    }

    fn visit_import_expression(&mut self, import: &ImportExpression<'a>) {
        self.module_call(Some(&import.source), import.span, "import()");
        walk::walk_import_expression(self, import);
    }

    fn visit_new_expression(&mut self, new: &NewExpression<'a>) {
        if new.callee.is_specific_id("Function") {
            self.not_native(new.span, "calls `new Function`");
        }
        walk::walk_new_expression(self, new);
    }

    fn visit_with_statement(&mut self, with: &WithStatement<'a>) {
        self.not_native(with.span(), "uses `with`");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tsx(source: &str) -> Module {
        read(Path::new("a.tsx"), source)
    }

    fn specifiers(module: &Module) -> Vec<&str> {
        module
            .imports
            .iter()
            .map(|i| i.specifier.as_str())
            .collect()
    }

    #[test]
    fn cmp_1_imports_used_only_as_types_are_dropped() {
        let m = tsx("import { Post } from '@prisma/client';\n\
             import type { A } from 'a';\n\
             import { type B } from 'b';\n\
             import c from 'c';\n\
             import 'd';\n\
             export { E } from 'e';\n\
             export const f = (p: Post, b: B, a: A) => c(p);\n\
             export const g = () => import('g');");
        assert_eq!(specifiers(&m), ["c", "d", "e", "g"]);
    }

    #[test]
    fn cmp_1_react_apis_outside_the_supported_set_block_a_component() {
        let m = tsx(
            "import React, { use, useState, type ReactNode } from 'react';\n\
             export function Ok({ children }: { children: ReactNode }) {\n\
               const [a] = useState<ReactNode>(null);\n\
               return <React.Fragment>{a}{children}</React.Fragment>;\n\
             }\n\
             export const Bad = () => <p>{use(ctx)}{React.Children.count(x)}</p>;\n\
             export const Memo = React.memo(() => <p />);",
        );
        assert!(m.units["Ok"].blockers.is_empty(), "{:?}", m.units["Ok"]);
        let messages = |unit: &str| -> Vec<String> {
            m.units[unit]
                .blockers
                .iter()
                .map(|b| b.message.clone())
                .collect()
        };
        assert_eq!(
            messages("Bad"),
            ["`Bad` uses React's `use`", "`Bad` uses React's `Children`"]
        );
        assert_eq!(messages("Memo")[0], "`Memo` is wrapped by `memo`");
    }

    #[test]
    fn cmp_1_server_actions_do_not_make_a_render_dynamic() {
        let m = tsx("import { cookies } from 'next/headers';\n\
             export default function P() {\n\
               async function save() { 'use server'; (await cookies()).set('a', '1'); }\n\
               return <form action={save} />;\n\
             }");
        assert!(m.dynamic.is_empty());
        assert_eq!(m.not_native[0].message, "defines a Server Action");
    }

    #[test]
    fn cmp_1_segment_config_is_read_through_typescript_casts() {
        let m = tsx("export const runtime = 'edge' as const;\nexport const revalidate = false;");
        assert_eq!(m.config.runtime, Some(("edge".to_owned(), 1)));
        assert_eq!(m.config.revalidate, Some((Revalidate::Never, 2)));
    }

    #[test]
    fn cmp_1_code_that_needs_an_engine_is_found() {
        let m =
            tsx("eval('1');\nnew Function('a');\nrequire(name);\nprocess.cwd();\nprocess.env.A;");
        let lines: Vec<u32> = m.not_native.iter().map(|f| f.line).collect();
        assert_eq!(lines, [1, 2, 3, 4]);
    }

    #[test]
    fn cmp_1_a_syntax_error_is_reported() {
        assert!(tsx("export default function (").parse_error.is_some());
    }
}
