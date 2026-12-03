//! The removal of TypeScript types.
//!
//! The types become spaces, so each line and column of the JavaScript is the line and column of the source, and a
//! stack names the source place. Only erasable syntax can go this way: no `enum`, no `namespace`, and no parameter
//! property. An import that a type only uses needs `import type`, as with `verbatimModuleSyntax`.

use std::ops::Range;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    AccessorProperty, Class, ClassElement, Declaration, ExportDefaultDeclarationKind, ExportSpecifier, FormalParameter,
    ImportDeclarationSpecifier, MethodDefinition, ModuleDeclaration, PropertyDefinition, Statement, TSAsExpression,
    TSClassImplements, TSNonNullExpression, TSSatisfiesExpression, TSThisParameter, TSTypeAnnotation, TSTypeAssertion,
    TSTypeParameterDeclaration, TSTypeParameterInstantiation, VariableDeclarator,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, LabeledSpan, SourceType, Span};

/// The words before the key of a class member that only TypeScript has.
const MEMBER_MODIFIERS: [&str; 5] = ["public", "private", "protected", "readonly", "override"];

/// Remove the types of the TypeScript module `source`, and return the JavaScript with the same lines and columns.
///
/// # Errors
///
/// Returns one line for each syntax error, and for each syntax that has no erasable form, such as an `enum`.
pub fn strip(path: &Path, source: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts().with_module(true)).parse();
    if parsed.diagnostics.has_errors() {
        let errors = parsed
            .diagnostics
            .errors()
            .map(|error| (error.labels.first().map(LabeledSpan::offset), &*error.message));
        return Err(describe(path, source, errors));
    }

    let mut blanker = Blanker {
        source,
        blanks: Vec::new(),
        refusals: Vec::new(),
    };
    blanker.visit_program(&parsed.program);
    if !blanker.refusals.is_empty() {
        let errors = blanker
            .refusals
            .iter()
            .map(|(offset, message)| (Some(*offset), *message));
        return Err(describe(path, source, errors));
    }
    Ok(blank(source, blanker.blanks))
}

/// A part of the source to blank. A whole statement or class member starts with `;`, so the code before it cannot
/// continue into the code after it.
struct Blank {
    range: Range<usize>,
    whole: bool,
}

/// Finds the type syntax of a program.
struct Blanker<'s> {
    source: &'s str,
    blanks: Vec<Blank>,
    /// The offset and the text of each syntax that has no erasable form.
    refusals: Vec<(u32, &'static str)>,
}

/// What happens to a declaration.
enum Erasure {
    Keep,
    Remove,
    Refuse(&'static str),
}

/// The erasure of `declaration`. A declaration with `declare`, a type, an interface, and an overload have no code.
fn erasure(declaration: &Declaration<'_>) -> Erasure {
    match declaration {
        Declaration::VariableDeclaration(variable) if variable.declare => Erasure::Remove,
        Declaration::FunctionDeclaration(function) if function.is_typescript_syntax() => Erasure::Remove,
        Declaration::ClassDeclaration(class) if class.declare => Erasure::Remove,
        Declaration::VariableDeclaration(_)
        | Declaration::FunctionDeclaration(_)
        | Declaration::ClassDeclaration(_) => Erasure::Keep,
        Declaration::TSTypeAliasDeclaration(_)
        | Declaration::TSInterfaceDeclaration(_)
        | Declaration::TSGlobalDeclaration(_) => Erasure::Remove,
        Declaration::TSEnumDeclaration(enumeration) if enumeration.declare => Erasure::Remove,
        Declaration::TSNamespaceDeclaration(namespace) if namespace.declare => Erasure::Remove,
        Declaration::TSExternalModuleDeclaration(module) if module.declare => Erasure::Remove,
        Declaration::TSEnumDeclaration(_) => Erasure::Refuse("an enum has no erasable form: use an object"),
        Declaration::TSNamespaceDeclaration(_) | Declaration::TSExternalModuleDeclaration(_) => {
            Erasure::Refuse("a namespace has no erasable form: use a module")
        }
        Declaration::TSImportEqualsDeclaration(_) => Erasure::Refuse("`import =` has no erasable form: use `import`"),
    }
}

impl Blanker<'_> {
    fn blank(&mut self, span: Span) {
        self.blank_range(span.start as usize..span.end as usize);
    }

    fn blank_range(&mut self, range: Range<usize>) {
        self.blanks.push(Blank { range, whole: false });
    }

    fn blank_whole(&mut self, span: Span) {
        self.blanks.push(Blank {
            range: span.start as usize..span.end as usize,
            whole: true,
        });
    }

    /// Blank `span` and the comma after it, so the list around it stays valid.
    fn blank_list_item(&mut self, span: Span) {
        let (start, end) = (span.start as usize, span.end as usize);
        let rest = &self.source[end..];
        let gap = rest.len() - rest.trim_start().len();
        let comma = usize::from(rest[gap..].starts_with(','));
        let end = if comma == 1 { end + gap + comma } else { end };
        self.blank_range(start..end);
    }

    /// Blank the first `mark` (`?` or `!`) from `start` to `end`.
    fn blank_mark(&mut self, start: u32, end: u32, mark: char) {
        let start = start as usize;
        if let Some(index) = self.source[start..end as usize].find(mark) {
            self.blank_range(start + index..start + index + 1);
        }
    }

    /// Blank each word of `words` from `start` to `end`.
    fn blank_words(&mut self, start: usize, end: usize, words: &[&str]) {
        let text = &self.source[start..end];
        let mut word_start = None;
        for (index, character) in text.char_indices().chain([(text.len(), ' ')]) {
            let in_word = character.is_alphanumeric() || character == '_' || character == '$';
            match word_start {
                None if in_word => word_start = Some(index),
                Some(begin) if !in_word => {
                    if words.contains(&&text[begin..index]) {
                        self.blank_range(start + begin..start + index);
                    }
                    word_start = None;
                }
                _ => {}
            }
        }
    }

    /// Blank the modifiers of a class member, from after its decorators to its key.
    fn blank_member_modifiers(&mut self, span: Span, decorators_end: Option<u32>, key: Span) {
        let start = decorators_end.unwrap_or(span.start) as usize;
        self.blank_words(start, key.start as usize, &MEMBER_MODIFIERS);
    }

    /// Blank the type-only specifiers of an import or an export. When each specifier is type-only, the whole statement
    /// goes, as the transform of TypeScript does.
    fn blank_type_specifiers(&mut self, statement: Span, types: &[Span], count: usize) {
        if !types.is_empty() && types.len() == count {
            self.blank_whole(statement);
        } else {
            for span in types {
                self.blank_list_item(*span);
            }
        }
    }

    fn visit_export_specifiers(&mut self, statement: Span, specifiers: &[ExportSpecifier<'_>]) {
        let types: Vec<Span> = specifiers
            .iter()
            .filter(|specifier| specifier.export_kind.is_type())
            .map(|specifier| specifier.span)
            .collect();
        self.blank_type_specifiers(statement, &types, specifiers.len());
    }
}

impl<'a> Visit<'a> for Blanker<'_> {
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        if let Some(declaration) = statement.as_declaration() {
            match erasure(declaration) {
                Erasure::Keep => walk::walk_statement(self, statement),
                Erasure::Remove => self.blank_whole(statement.span()),
                Erasure::Refuse(message) => self.refusals.push((statement.span().start, message)),
            }
            return;
        }
        let Some(module) = statement.as_module_declaration() else {
            walk::walk_statement(self, statement);
            return;
        };
        let span = module.span();
        match module {
            ModuleDeclaration::ImportDeclaration(import) => {
                if import.import_kind.is_type() {
                    self.blank_whole(span);
                    return;
                }
                let specifiers: &[ImportDeclarationSpecifier<'_>] =
                    import.specifiers.as_ref().map_or(&[], |list| list.as_slice());
                let types: Vec<Span> = specifiers
                    .iter()
                    .filter_map(|specifier| match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(named) if named.import_kind.is_type() => {
                            Some(named.span)
                        }
                        _ => None,
                    })
                    .collect();
                self.blank_type_specifiers(span, &types, specifiers.len());
            }
            ModuleDeclaration::ExportDeclaration(export) => match erasure(&export.declaration) {
                Erasure::Keep => walk::walk_statement(self, statement),
                Erasure::Remove => self.blank_whole(span),
                Erasure::Refuse(message) => self.refusals.push((span.start, message)),
            },
            ModuleDeclaration::ExportNamedDeclaration(export) if export.export_kind.is_type() => self.blank_whole(span),
            ModuleDeclaration::ExportFromDeclaration(export) if export.export_kind.is_type() => self.blank_whole(span),
            ModuleDeclaration::ExportAllDeclaration(export) if export.export_kind.is_type() => self.blank_whole(span),
            ModuleDeclaration::ExportNamedDeclaration(export) => self.visit_export_specifiers(span, &export.specifiers),
            ModuleDeclaration::ExportFromDeclaration(export) => self.visit_export_specifiers(span, &export.specifiers),
            ModuleDeclaration::ExportDefaultDeclaration(export) => match &export.declaration {
                ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => self.blank_whole(span),
                ExportDefaultDeclarationKind::FunctionDeclaration(function) if function.is_typescript_syntax() => {
                    self.blank_whole(span);
                }
                _ => walk::walk_statement(self, statement),
            },
            ModuleDeclaration::ExportAllDeclaration(_) => {}
            ModuleDeclaration::TSExportAssignment(_) => {
                self.refusals
                    .push((span.start, "`export =` has no erasable form: use `export default`"));
            }
            ModuleDeclaration::TSNamespaceExportDeclaration(_) => {
                self.refusals
                    .push((span.start, "`export as namespace` has no erasable form"));
            }
        }
    }

    fn visit_class(&mut self, class: &Class<'a>) {
        if class.r#abstract {
            let before = class.id.as_ref().map_or(class.body.span.start, |id| id.span.start);
            self.blank_words(class.span.start as usize, before as usize, &["abstract"]);
        }
        if let (Some(first), Some(last)) = (class.implements.first(), class.implements.last()) {
            let keyword = self.source[..first.span.start as usize]
                .rfind("implements")
                .unwrap_or_default();
            self.blank_range(keyword..last.span.end as usize);
        }
        walk::walk_class(self, class);
    }

    fn visit_ts_class_implements(&mut self, _implements: &TSClassImplements<'a>) {}

    fn visit_class_element(&mut self, element: &ClassElement<'a>) {
        let declared = matches!(element, ClassElement::PropertyDefinition(property) if property.declare);
        if element.is_typescript_syntax() || declared {
            self.blank_whole(element.span());
        } else {
            walk::walk_class_element(self, element);
        }
    }

    fn visit_method_definition(&mut self, method: &MethodDefinition<'a>) {
        let decorators_end = method.decorators.last().map(|decorator| decorator.span.end);
        self.blank_member_modifiers(method.span, decorators_end, method.key.span());
        if method.optional {
            self.blank_mark(method.key.span().end, method.value.params.span.start, '?');
        }
        walk::walk_method_definition(self, method);
    }

    fn visit_property_definition(&mut self, property: &PropertyDefinition<'a>) {
        let decorators_end = property.decorators.last().map(|decorator| decorator.span.end);
        self.blank_member_modifiers(property.span, decorators_end, property.key.span());
        if property.optional || property.definite {
            let end = property
                .type_annotation
                .as_ref()
                .map_or(property.span.end, |annotation| annotation.span.start);
            let mark = if property.optional { '?' } else { '!' };
            self.blank_mark(property.key.span().end, end, mark);
        }
        walk::walk_property_definition(self, property);
    }

    fn visit_accessor_property(&mut self, property: &AccessorProperty<'a>) {
        let decorators_end = property.decorators.last().map(|decorator| decorator.span.end);
        self.blank_member_modifiers(property.span, decorators_end, property.key.span());
        walk::walk_accessor_property(self, property);
    }

    fn visit_formal_parameter(&mut self, parameter: &FormalParameter<'a>) {
        if parameter.accessibility.is_some() || parameter.readonly || parameter.r#override {
            self.refusals.push((
                parameter.span.start,
                "a parameter property has no erasable form: assign the field",
            ));
            return;
        }
        if parameter.optional {
            let end = parameter
                .type_annotation
                .as_ref()
                .map_or(parameter.span.end, |annotation| annotation.span.start);
            self.blank_mark(parameter.pattern.span().end, end, '?');
        }
        walk::walk_formal_parameter(self, parameter);
    }

    fn visit_variable_declarator(&mut self, declarator: &VariableDeclarator<'a>) {
        if declarator.definite
            && let Some(annotation) = &declarator.type_annotation
        {
            self.blank_mark(declarator.id.span().end, annotation.span.start, '!');
        }
        walk::walk_variable_declarator(self, declarator);
    }

    fn visit_ts_this_parameter(&mut self, parameter: &TSThisParameter<'a>) {
        self.blank_list_item(parameter.span);
    }

    fn visit_ts_type_annotation(&mut self, annotation: &TSTypeAnnotation<'a>) {
        self.blank(annotation.span);
    }

    fn visit_ts_type_parameter_declaration(&mut self, parameters: &TSTypeParameterDeclaration<'a>) {
        self.blank(parameters.span);
    }

    fn visit_ts_type_parameter_instantiation(&mut self, arguments: &TSTypeParameterInstantiation<'a>) {
        self.blank(arguments.span);
    }

    fn visit_ts_as_expression(&mut self, expression: &TSAsExpression<'a>) {
        self.blank_range(expression.expression.span().end as usize..expression.span.end as usize);
        self.visit_expression(&expression.expression);
    }

    fn visit_ts_satisfies_expression(&mut self, expression: &TSSatisfiesExpression<'a>) {
        self.blank_range(expression.expression.span().end as usize..expression.span.end as usize);
        self.visit_expression(&expression.expression);
    }

    fn visit_ts_non_null_expression(&mut self, expression: &TSNonNullExpression<'a>) {
        self.blank_range(expression.span.end as usize - 1..expression.span.end as usize);
        self.visit_expression(&expression.expression);
    }

    fn visit_ts_type_assertion(&mut self, expression: &TSTypeAssertion<'a>) {
        self.blank_range(expression.span.start as usize..expression.expression.span().start as usize);
        self.visit_expression(&expression.expression);
    }
}

/// `source` with a space for each character of `blanks`. A line break stays, so each line keeps its number.
fn blank(source: &str, mut blanks: Vec<Blank>) -> String {
    blanks.sort_unstable_by_key(|blank| blank.range.start);
    let mut output = String::with_capacity(source.len());
    let mut copied = 0;
    for blank in blanks {
        let start = blank.range.start.max(copied);
        if start >= blank.range.end {
            continue;
        }
        output.push_str(&source[copied..start]);
        let mut characters = source[start..blank.range.end].chars();
        if blank.whole && start == blank.range.start {
            characters.next();
            output.push(';');
        }
        output.extend(characters.map(|character| match character {
            '\n' | '\r' | '\u{2028}' | '\u{2029}' => character,
            _ => ' ',
        }));
        copied = blank.range.end;
    }
    output.push_str(&source[copied..]);
    output
}

/// One line for each error: the path, the line and column of the error's offset, and its message.
fn describe<'a>(path: &Path, source: &str, errors: impl Iterator<Item = (Option<u32>, &'a str)>) -> String {
    let lines: Vec<String> = errors
        .map(|(offset, message)| match offset {
            Some(offset) => {
                let (line, column) = place(source, offset);
                format!("{}:{line}:{column}: {message}", path.display())
            }
            None => format!("{}: {message}", path.display()),
        })
        .collect();
    lines.join("\n")
}

/// The line and column, both from 1, of the byte `offset` in `source`. The column counts characters.
fn place(source: &str, offset: u32) -> (usize, usize) {
    let before = source.get(..offset as usize).unwrap_or(source);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |text| text.chars().count()) + 1;
    (line, column)
}
