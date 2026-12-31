const vscode = require('vscode');
const { spawn, spawnSync } = require('node:child_process');
const path = require('node:path');
const fs = require('node:fs');
const crypto = require('node:crypto');
const { besideCompiler, createExecutableResolver } = require('./executables');

const LANGUAGE_ID = 'zirk';
const INIT_LANGUAGE_ID = 'zirk-init';
const DIAGNOSTIC_SOURCE = 'zirk';
const OUTPUT_CHANNEL_NAME = 'Zirk';
const CONFIG_SECTION = 'zirk';

let diagnosticCollection;
let outputChannel;
let statusBarItem;
let workspaceToolItem;
let executables;
const activeWorkspaceTools = new Set();
let tripleQuoteGuide;
let tripleQuoteEndpoint;
const lspDiagnostics = new Map();

// Set while a `zirk-lsp` language client is running. The server owns the LSP
// providers for `zirk` documents; the CLI bridge stays silent for overlapping
// diagnostics, hover, and formatting paths.
let languageClient;

const pendingLiveChecks = new Map();
const runningLiveChecks = new Set();
const liveTempFiles = new Set();

// `zirk check --types` output, per document URI — refreshed by the same
// bridge pass that produces diagnostics, so hover never spawns the
// compiler on its own (`editor-cli-bridge`, "Type-map retrieval").
const typeMaps = new Map();

// Brand syntax palette (zirk-lang-site tokens). Every scope ends in `.zirk`,
// so the rules only ever touch Zirk files — the active theme stays in charge
// of everything else. Applied before starting the asynchronous language server
// so its startup time cannot leave the editor in the theme's fallback colors.
const BRAND_TEXTMATE_RULES = [
    // keywords declarativas: class, fn, import, trait…
    { scope: ['keyword.declaration.zirk', 'keyword.control.import.zirk', 'storage.type.function.zirk'], settings: { foreground: '#8E6CFF' } },
    // control de flujo: if, match, try, for, task…
    { scope: 'keyword.control.zirk', settings: { foreground: '#EC4899' } },
    // salidas: return, throw, break, continue
    { scope: 'keyword.control.exit.zirk', settings: { foreground: '#F7C65C' } },
    // mutabilidad: mut, inmut, inmut::strict, share, sync
    { scope: 'storage.modifier.mutability.zirk', settings: { foreground: '#F7C65C' } },
    // modificadores: public, private, static, final, inner, abstract…
    { scope: 'storage.modifier.zirk', settings: { foreground: '#A78BFA' } },
    // tipos builtin: Int32, String, Void…
    { scope: 'storage.type.zirk', settings: { foreground: '#32D4C6' } },
    // clases/contratos de usuario (Capitalized)
    { scope: ['entity.name.type.zirk', 'entity.name.class.zirk'], settings: { foreground: '#34D399' } },
    // tipos importados y alias de tipo
    { scope: ['entity.name.type.imported.zirk', 'entity.name.type.import.alias.zirk'], settings: { foreground: '#34D399' } },
    // declaración de fn/método
    { scope: 'entity.name.function.zirk', settings: { foreground: '#39C6FF' } },
    // llamadas
    { scope: 'entity.name.function.call.zirk', settings: { foreground: '#38BDF8' } },
    // strings, chars, regex
    { scope: ['string.quoted.double.zirk', 'string.quoted.triple.zirk', 'string.regexp.zirk', 'constant.character.zirk'], settings: { foreground: '#FF4FA3' } },
    // números y duraciones
    { scope: ['constant.numeric.integer.zirk', 'constant.numeric.float.zirk', 'constant.numeric.hex.zirk', 'constant.numeric.octal.zirk', 'constant.numeric.binary.zirk', 'constant.numeric.duration.zirk'], settings: { foreground: '#60A5FA' } },
    // constantes booleanas y opcionales
    { scope: 'constant.language.zirk', settings: { foreground: '#FF6B81' } },
    // variantes Result: éxito en verde, error en coral
    { scope: 'constant.language.result-success.zirk', settings: { foreground: '#34D399' } },
    { scope: 'constant.language.result-error.zirk', settings: { foreground: '#FF6B81' } },
    // this / super / outer
    { scope: 'variable.language.zirk', settings: { foreground: '#FFD166' } },
    // decoradores @name
    { scope: ['meta.decorator.zirk', 'entity.name.function.decorator.zirk', 'punctuation.decorator.zirk'], settings: { foreground: '#F4A261' } },
    // marcadores #name (#override)
    { scope: 'comment.line.marker.zirk', settings: { foreground: '#6A6A75' } },
    // módulos en imports: std.io y similares
    { scope: 'support.module.standard.zirk', settings: { foreground: '#F4A261' } },
    // rutas de paquetes externos como texto neutral
    { scope: 'support.module.external.zirk', settings: { foreground: '#D4D4D8' } },
    // separador de submódulo estándar
    { scope: 'punctuation.separator.module-path.zirk', settings: { foreground: '#F7F7FA' } },
    // funciones y valores importados y alias de valor
    { scope: ['variable.other.imported.zirk', 'variable.other.import.alias.zirk'], settings: { foreground: '#39C6FF' } },
    // nombres importados sin alias (otros contextos)
    { scope: 'variable.other.readwrite.zirk', settings: { foreground: '#F7F7FA' } },
    // builtins: stdin/stdout/stderr, println, assert…
    { scope: ['support.variable.zirk', 'support.function.zirk'], settings: { foreground: '#39C6FF' } },
    // argumentos nombrados
    { scope: 'variable.parameter.zirk', settings: { foreground: '#B8B8C3', fontStyle: 'italic' } },
    // operadores (incluye `->` de alias, `is`/`as?` de cast, `|>` pipe)
    { scope: ['keyword.operator.zirk', 'keyword.operator.alias.zirk', 'keyword.operator.cast.zirk', 'keyword.operator.pipe.zirk', 'keyword.operator.range.zirk'], settings: { foreground: '#A78BFA' } },
    { scope: ['punctuation.section.array.begin.zirk', 'punctuation.section.array.end.zirk', 'punctuation.section.brackets.begin.zirk', 'punctuation.section.brackets.end.zirk'], settings: { foreground: '#8E6CFF' } },
    // puntuación de interpolación `{`/`}` dentro de strings
    { scope: ['punctuation.section.embedded.begin.zirk', 'punctuation.section.embedded.end.zirk'], settings: { foreground: '#8E6CFF' } },
    // comentarios normales (// y /* */)
    { scope: ['comment.line.double-slash.zirk', 'comment.block.zirk'], settings: { foreground: '#A3A3AF', fontStyle: 'italic' } },
];

// `.zkinit` has its own language id and grammar so configuration roles remain
// readable without changing the coloring of ordinary `.zrk` source files.
const BRAND_ZKINIT_TEXTMATE_RULES = [
    { scope: 'keyword.control.section.zirk-init', settings: { foreground: '#8E6CFF' } },
    { scope: 'variable.other.key.zirk-init', settings: { foreground: '#F7C65C' } },
    { scope: 'support.constant.capability.zirk-init', settings: { foreground: '#A78BFA' } },
    { scope: 'storage.type.builtin.zirk-init', settings: { foreground: '#32D4C6' } },
    { scope: 'entity.name.type.custom.zirk-init', settings: { foreground: '#34D399' } },
    { scope: 'constant.language.option.zirk-init', settings: { foreground: '#F4A261' } },
    { scope: 'constant.language.build-target.zirk-init', settings: { foreground: '#60A5FA' } },
    { scope: 'constant.language.boolean.zirk-init', settings: { foreground: '#FF6B81' } },
    { scope: 'string.quoted.double.zirk-init', settings: { foreground: '#FF4FA3' } },
    { scope: 'constant.other.version.zirk-init', settings: { foreground: '#FF4FA3' } },
    { scope: 'constant.numeric.zirk-init', settings: { foreground: '#60A5FA' } },
    { scope: ['punctuation.section.braces.zirk-init', 'punctuation.separator.key-value.zirk-init', 'punctuation.terminator.zirk-init'], settings: { foreground: '#8E6CFF' } },
    { scope: ['comment.line.double-slash.zirk-init', 'comment.line.number-sign.zirk-init'], settings: { foreground: '#A3A3AF', fontStyle: 'italic' } },
];

// Semantic tokens arrive after TextMate's first paint. These language-qualified
// selectors keep the same Zirk palette when the language server refines symbol
// roles, while leaving semantic colors in every other language to its theme.
const BRAND_SEMANTIC_TOKEN_RULES = {
    'namespace:zirk': '#F4A261',
    // User-defined types are green in TextMate (`entity.name.type.zirk`).
    // Keep semantic refreshes on the same color; only standard-library types
    // share the cyan used by TextMate's builtin type scope.
    'type:zirk': '#34D399',
    'type.defaultLibrary:zirk': '#32D4C6',
    // Imports carry a semantic modifier that can override TextMate scopes.
    // Preserve the palette color for each imported symbol kind.
    'type.import:zirk': '#34D399',
    'class.import:zirk': '#34D399',
    'interface.import:zirk': '#34D399',
    'struct.import:zirk': '#34D399',
    'enum.import:zirk': '#34D399',
    'function.import:zirk': '#39C6FF',
    'method.import:zirk': '#38BDF8',
    'class:zirk': '#34D399',
    'interface:zirk': '#34D399',
    'struct:zirk': '#34D399',
    'enum:zirk': '#34D399',
    'enumMember:zirk': '#FF6B81',
    'typeParameter:zirk': '#A78BFA',
    'parameter:zirk': { foreground: '#B8B8C3', fontStyle: 'italic' },
    'local:zirk': '#F7F7FA',
    'variable:zirk': '#F7F7FA',
    'variable.import:zirk': '#39C6FF',
    'variable.defaultLibrary:zirk': '#39C6FF',
    'property:zirk': '#F7C65C',
    'function:zirk': '#39C6FF',
    'function.defaultLibrary:zirk': '#39C6FF',
    'method:zirk': '#38BDF8',
    'method.defaultLibrary:zirk': '#38BDF8',
    '*.declaration:zirk': { fontStyle: 'bold' },
    '*.reference:zirk': { fontStyle: 'italic' },
    // Catch imported token kinds not covered above; concrete selectors such as
    // variable.import and function.import keep their more specific colors.
    '*.import:zirk': { foreground: '#34D399', fontStyle: 'italic' },
};

/** True when a textMateRule's scope belongs to Zirk (ours or the user's own). */
function isZirkScopeRule(rule) {
    const scopes = Array.isArray(rule.scope) ? rule.scope : [rule.scope];
    return scopes.some(s => typeof s === 'string' && s.includes('.zirk'));
}

/**
 * Adds or removes the brand rules in `editor.tokenColorCustomizations`,
 * preserving any user-defined rules. Scopes are `.zirk`-suffixed, so other
 * languages are untouched even though the setting is global.
 */
async function applyBrandPalette(enabled) {
    const editorConfig = vscode.workspace.getConfiguration('editor');
    const current = editorConfig.get('tokenColorCustomizations') || {};
    const kept = (current.textMateRules || []).filter(rule => !isZirkScopeRule(rule));
    const textMateRules = enabled
        ? [...kept, ...BRAND_TEXTMATE_RULES, ...BRAND_ZKINIT_TEXTMATE_RULES]
        : kept;
    const next = { ...current, textMateRules };
    if (next.textMateRules.length === 0) {
        delete next.textMateRules;
    }
    // Avoid writing the same global setting every time the extension activates.
    // Rewriting it causes a theme refresh, which is the visible color switch
    // users saw while the language server was starting.
    if (JSON.stringify(current) !== JSON.stringify(next)) {
        try {
            await editorConfig.update('tokenColorCustomizations', next, vscode.ConfigurationTarget.Global);
        } catch (err) {
            outputChannel?.appendLine(`[palette] could not update tokenColorCustomizations: ${err}`);
        }
    }

    const currentSemantic = editorConfig.get('semanticTokenColorCustomizations') || {};
    const currentSemanticRules = currentSemantic.rules || {};
    const semanticRules = { ...currentSemanticRules };
    for (const selector of Object.keys(BRAND_SEMANTIC_TOKEN_RULES)) {
        delete semanticRules[selector];
    }
    if (enabled) {
        Object.assign(semanticRules, BRAND_SEMANTIC_TOKEN_RULES);
    }
    const nextSemantic = { ...currentSemantic };
    if (Object.keys(semanticRules).length > 0) {
        nextSemantic.rules = semanticRules;
    } else {
        delete nextSemantic.rules;
    }
    if (JSON.stringify(currentSemantic) === JSON.stringify(nextSemantic)) {
        return;
    }
    try {
        await editorConfig.update('semanticTokenColorCustomizations', nextSemantic, vscode.ConfigurationTarget.Global);
    } catch (err) {
        outputChannel?.appendLine(`[palette] could not update semanticTokenColorCustomizations: ${err}`);
    }
}

const DEPRECATED_TYPES = new Map([
    ['BinaryFloat', 'Float'],
    ['BinaryFloat16', 'Float16'],
    ['BinaryFloat32', 'Float32'],
    ['BinaryFloat64', 'Float64'],
    ['BinaryFloat128', 'Float128'],
    ['Decimal16', 'Decimal'],
    ['Decimal32', 'Decimal'],
    ['Decimal64', 'Decimal'],
    ['Decimal128', 'Decimal'],
]);

async function activate(context) {
    outputChannel = vscode.window.createOutputChannel(OUTPUT_CHANNEL_NAME);
    // VS Code first paints TextMate tokens with the active theme. Install the
    // Zirk-only overrides before any asynchronous language-server startup so
    // the file does not sit in the theme palette while the server initializes.
    await applyBrandPalette(vscode.workspace.getConfiguration(CONFIG_SECTION).get('brandColors', true));
    diagnosticCollection = vscode.languages.createDiagnosticCollection(DIAGNOSTIC_SOURCE);

    context.subscriptions.push(outputChannel, diagnosticCollection);
    registerExecutableResolver(context);
    registerDebugAdapter(context);

    statusBarItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 0);
    statusBarItem.text = '$(sync~spin) Zirk: Starting';
    statusBarItem.tooltip = 'Starting the Zirk language service';
    statusBarItem.show();
    context.subscriptions.push(statusBarItem);

    // The language server takes over diagnostics, hover and formatting when
    // its binary exists; everything else below is untouched either way.
    const serverRunning = await startLanguageClient(context);
    if (serverRunning) {
        // The bridge may already have run once while the client started —
        // its entries would sit next to the server's own diagnostics.
        diagnosticCollection.clear();
    }

    tripleQuoteGuide = vscode.window.createTextEditorDecorationType({
        // Each content row gets the same `│` cap as the delimiters, anchored
        // at the opening delimiter column. The thin space keeps content clear
        // of the guide without changing the source or its indentation.
        before: {
            contentText: '│\u2009',
            color: '#FF4FA3',
        },
        rangeBehavior: vscode.DecorationRangeBehavior.ClosedClosed,
    });
    // The first quote becomes a cap for the ruler (`│''`) only when the
    // scanner found a complete `''' … '''` pair. The source stays unchanged.
    tripleQuoteEndpoint = vscode.window.createTextEditorDecorationType({
        color: 'transparent',
        before: {
            contentText: '│',
            color: '#FF4FA3',
            margin: '0 -1ch 0 0',
        },
        rangeBehavior: vscode.DecorationRangeBehavior.ClosedClosed,
    });
    context.subscriptions.push(tripleQuoteGuide, tripleQuoteEndpoint);

    statusBarItem.text = serverRunning ? '$(server) Zirk: Ready' : '$(warning) Zirk: CLI fallback';
    statusBarItem.tooltip = serverRunning
        ? 'The Zirk language server is ready'
        : 'The language server is unavailable; compiler-backed CLI features are active';
    statusBarItem.command = serverRunning ? undefined : 'zirk.check';
    statusBarItem.show();

    const checkCommand = vscode.commands.registerCommand('zirk.check', () => {
        const editor = vscode.window.activeTextEditor;
        if (editor?.document.languageId === LANGUAGE_ID) {
            checkDocument(editor.document, true);
        }
    });

    const buildCommand = vscode.commands.registerCommand('zirk.build', () => {
        const editor = vscode.window.activeTextEditor;
        if (editor?.document.languageId === LANGUAGE_ID) {
            runBuildOrRun(editor.document, 'build');
        }
    });

    const runCommand = vscode.commands.registerCommand('zirk.run', () => {
        const editor = vscode.window.activeTextEditor;
        if (editor?.document.languageId === LANGUAGE_ID) {
            runBuildOrRun(editor.document, 'run');
        }
    });

    context.subscriptions.push(checkCommand, buildCommand, runCommand);

    const openDisposable = vscode.workspace.onDidOpenTextDocument(document => {
        if (document.languageId === LANGUAGE_ID) {
            lspDiagnostics.delete(document.uri.toString());
            if (languageClient && vscode.window.activeTextEditor?.document.uri.toString() === document.uri.toString()) {
                setLanguageStatus('$(sync~spin) Zirk: Indexing', 'Analyzing the open Zirk workspace');
            }
            checkDocument(document);
        }
    });

    const saveDisposable = vscode.workspace.onDidSaveTextDocument(document => {
        if (document.languageId === LANGUAGE_ID) {
            checkDocument(document);
        }
    });

    const changeDisposable = vscode.workspace.onDidChangeTextDocument(event => {
        const document = event.document;
        updateTripleQuoteGuideForDocument(document);
        if (document.languageId !== LANGUAGE_ID || document.isUntitled || document.uri.scheme !== 'file') {
            return;
        }
        if (languageClient) {
            lspDiagnostics.delete(document.uri.toString());
            if (vscode.window.activeTextEditor?.document.uri.toString() === document.uri.toString()) {
                setLanguageStatus('$(sync~spin) Zirk: Indexing', 'Updating semantic information for this document');
            }
        }
        const config = vscode.workspace.getConfiguration(CONFIG_SECTION, document.uri);
        if (config.get('checkOnType', true)) {
            scheduleLiveCheck(document);
        }
    });

    const closeDisposable = vscode.workspace.onDidCloseTextDocument(document => {
        const key = document.uri.toString();
        const timer = pendingLiveChecks.get(key);
        if (timer) {
            clearTimeout(timer);
            pendingLiveChecks.delete(key);
        }
        runningLiveChecks.delete(key);
        removeLiveTempFile(document.uri.fsPath);
        diagnosticCollection.delete(document.uri);
        typeMaps.delete(document.uri.toString());
        lspDiagnostics.delete(key);
    });

    const activeEditorDisposable = vscode.window.onDidChangeActiveTextEditor(editor => {
        if (editor?.document.languageId === LANGUAGE_ID) {
            updateStatusBarForDocument(editor.document);
        }
        updateTripleQuoteGuide(editor);
    });

    context.subscriptions.push(openDisposable, saveDisposable, changeDisposable, closeDisposable, activeEditorDisposable);

    const configDisposable = vscode.workspace.onDidChangeConfiguration(event => {
        if (event.affectsConfiguration(`${CONFIG_SECTION}.brandColors`)) {
            applyBrandPalette(vscode.workspace.getConfiguration(CONFIG_SECTION).get('brandColors', true));
        }
    });
    context.subscriptions.push(configDisposable);

    for (const document of vscode.workspace.textDocuments) {
        if (document.languageId === LANGUAGE_ID) {
            checkDocument(document);
        }
    }
    updateTripleQuoteGuide(vscode.window.activeTextEditor);

    const taskProvider = vscode.tasks.registerTaskProvider('zirk', {
        provideTasks() {
            return provideZirkTasks();
        },
        resolveTask(task) {
            return resolveZirkTask(task);
        }
    });
    context.subscriptions.push(taskProvider);

    const codeActions = vscode.languages.registerCodeActionsProvider(LANGUAGE_ID, {
        provideCodeActions(document, range, context) {
            // Some VS Code-compatible clients do not support versioned
            // document changes, so zirk-lsp omits its code-action provider.
            // Keep the narrow, single-document deprecated-type fix available
            // in that case.
            if (languageClient?.initializeResult?.capabilities?.codeActionProvider) {
                return [];
            }
            return provideDeprecatedTypeActions(document, context);
        }
    }, {
        providedCodeActionKinds: [vscode.CodeActionKind.QuickFix]
    });
    context.subscriptions.push(codeActions);

    if (!serverRunning) {
        const formatter = vscode.languages.registerDocumentFormattingEditProvider(LANGUAGE_ID, {
            async provideDocumentFormattingEdits(document, options, token) {
                const formatted = await tryZirkFormat(document);
                if (formatted !== undefined) {
                    const lastLine = document.lineAt(document.lineCount - 1);
                    const fullRange = new vscode.Range(0, 0, document.lineCount - 1, lastLine.text.length);
                    return [vscode.TextEdit.replace(fullRange, formatted)];
                }
                return provisionalFormat(document, options);
            }
        });

        context.subscriptions.push(formatter);

        const hover = vscode.languages.registerHoverProvider(LANGUAGE_ID, {
            provideHover(document, position) {
                return provideTypeHover(document, position);
            }
        });
        context.subscriptions.push(hover);
    }
}

/** Paints the opening delimiter column strictly between each `'''` pair. */
function updateTripleQuoteGuide(editor) {
    if (!tripleQuoteGuide || !editor || editor.document.languageId !== LANGUAGE_ID) {
        return;
    }
    const delimiters = [];
    const matcher = /'''/g;
    const text = editor.document.getText();
    let match;
    while ((match = matcher.exec(text)) !== null) {
        delimiters.push(match.index);
    }

    const ranges = [];
    const endpoints = [];
    for (let i = 0; i + 1 < delimiters.length; i += 2) {
        const open = editor.document.positionAt(delimiters[i]);
        const close = editor.document.positionAt(delimiters[i + 1]);
        endpoints.push(
            new vscode.Range(open, open.translate(0, 1)),
            new vscode.Range(close, close.translate(0, 1))
        );
        for (let line = open.line + 1; line < close.line; line += 1) {
            const character = Math.min(open.character, editor.document.lineAt(line).text.length);
            // Place the virtual cap at the same source column as the opening
            // delimiter. The line's first content character remains editable.
            const position = new vscode.Position(line, character);
            ranges.push(new vscode.Range(position, position));
        }
    }
    editor.setDecorations(tripleQuoteGuide, ranges);
    editor.setDecorations(tripleQuoteEndpoint, endpoints);
}

function updateTripleQuoteGuideForDocument(document) {
    const editor = vscode.window.activeTextEditor;
    if (editor?.document === document) {
        updateTripleQuoteGuide(editor);
    }
}

function provisionalFormat(document, options) {
    const textEdits = [];
    const lineCount = document.lineCount;
    let indentLevel = 0;
    const tabSize = options.tabSize || 4;
    const insertSpaces = options.insertSpaces !== false;
    const indentStr = insertSpaces ? ' '.repeat(tabSize) : '\t';

    for (let i = 0; i < lineCount; i++) {
        const line = document.lineAt(i);
        let text = line.text.trim();

        if (text.startsWith('}') || text.startsWith(']')) {
            indentLevel = Math.max(0, indentLevel - 1);
        }

        let formatted = text;
        if (text.length > 0) {
            formatted = indentStr.repeat(indentLevel) + text;
        }

        if (text.endsWith('{') || text.endsWith('[')) {
            indentLevel++;
        }

        if (formatted !== line.text) {
            const range = new vscode.Range(i, 0, i, line.text.length);
            textEdits.push(vscode.TextEdit.replace(range, formatted));
        }
    }
    return textEdits;
}

function tryZirkFormat(document) {
    const executable = findCompiler(document.uri, 'build');
    if (!executable) {
        return Promise.resolve(undefined);
    }

    const filePath = document.uri.fsPath;
    const tempPath = path.join(path.dirname(filePath), `.${path.basename(filePath)}.zirk-fmt.zrk`);
    const before = document.getText();

    try {
        fs.writeFileSync(tempPath, before);
    } catch {
        return Promise.resolve(undefined);
    }

    return new Promise(resolve => {
        const child = spawn(executable, ['format', tempPath], {
            cwd: path.dirname(tempPath),
        });

        let stdout = '';
        child.stdout.on('data', chunk => {
            stdout += chunk.toString();
        });

        const finish = result => {
            try {
                fs.unlinkSync(tempPath);
            } catch {
                // temp file may already be gone
            }
            resolve(result);
        };

        child.on('error', () => finish(undefined));
        child.on('close', code => {
            if (code !== 0) {
                finish(undefined);
                return;
            }

            let afterFile;
            try {
                afterFile = fs.readFileSync(tempPath, 'utf8');
            } catch {
                afterFile = undefined;
            }

            if (afterFile !== undefined && afterFile !== before) {
                finish(afterFile);
            } else if (stdout.trim().length > 0) {
                finish(stdout);
            } else {
                finish(undefined);
            }
        });
    });
}

function provideDeprecatedTypeActions(document, context) {
    const actions = [];
    for (const diagnostic of context.diagnostics) {
        if (diagnostic.source !== DIAGNOSTIC_SOURCE) {
            continue;
        }

        const wordRange = document.getWordRangeAtPosition(
            diagnostic.range.start,
            /[A-Za-z_]\w*/
        );
        if (!wordRange) {
            continue;
        }

        const name = document.getText(wordRange);
        const replacement = DEPRECATED_TYPES.get(name);
        if (!replacement) {
            continue;
        }

        const action = new vscode.CodeAction(
            `Replace \`${name}\` with \`${replacement}\``,
            vscode.CodeActionKind.QuickFix
        );
        action.diagnostics = [diagnostic];
        action.isPreferred = true;
        action.edit = new vscode.WorkspaceEdit();
        action.edit.replace(document.uri, wordRange, replacement);
        actions.push(action);
    }
    return actions;
}

function deactivate() {
    for (const timer of pendingLiveChecks.values()) {
        clearTimeout(timer);
    }
    pendingLiveChecks.clear();
    runningLiveChecks.clear();
    typeMaps.clear();
    for (const tempPath of liveTempFiles) {
        try {
            fs.unlinkSync(tempPath);
        } catch {
            // already gone
        }
    }
    liveTempFiles.clear();
}

function liveTempPath(filePath) {
    return path.join(path.dirname(filePath), `.${path.basename(filePath)}.zirk-live.zrk`);
}

function removeLiveTempFile(filePath) {
    const tempPath = liveTempPath(filePath);
    liveTempFiles.delete(tempPath);
    try {
        fs.unlinkSync(tempPath);
    } catch {
        // temp file may not exist
    }
}

function scheduleLiveCheck(document) {
    const key = document.uri.toString();
    const existing = pendingLiveChecks.get(key);
    if (existing) {
        clearTimeout(existing);
    }

    const config = vscode.workspace.getConfiguration(CONFIG_SECTION, document.uri);
    const delay = Math.max(100, config.get('checkDelay', 500));

    const timer = setTimeout(() => {
        pendingLiveChecks.delete(key);
        liveCheckDocument(document);
    }, delay);
    pendingLiveChecks.set(key, timer);
}

function liveCheckDocument(document) {
    if (languageClient) {
        // The server owns diagnostics for this document.
        return;
    }
    const key = document.uri.toString();
    if (runningLiveChecks.has(key)) {
        scheduleLiveCheck(document);
        return;
    }

    const executable = findCompiler(document.uri, 'check');
    if (!executable) {
        return;
    }

    const filePath = document.uri.fsPath;
    const tempPath = liveTempPath(filePath);

    try {
        fs.writeFileSync(tempPath, document.getText());
    } catch (error) {
        outputChannel.appendLine(`Could not write the live-check temp file: ${error.message}`);
        return;
    }
    liveTempFiles.add(tempPath);
    runningLiveChecks.add(key);

    runCheck(document, executable, tempPath, () => {
        runningLiveChecks.delete(key);
        removeLiveTempFile(filePath);
    });
}

function checkDocument(document, manual = false) {
    if (languageClient || document.languageId !== LANGUAGE_ID) {
        return;
    }

    if (document.isUntitled || document.uri.scheme !== 'file') {
        return;
    }

    if (!manual) {
        const config = vscode.workspace.getConfiguration(CONFIG_SECTION, document.uri);
        if (!config.get('checkOnSave', true)) {
            return;
        }
    }

    const executable = findCompiler(document.uri, 'check');
    if (!executable) {
        outputChannel.appendLine('No zirk or zirk-check executable found.');
        outputChannel.appendLine('Set zirk.executablePath or build the compiler with `cargo build -p zirk-cli --bin zirk-check --no-default-features`.');
        updateStatusBar(document.uri, false, 'no compiler');
        return;
    }

    const filePath = document.uri.fsPath;
    runCheck(document, executable, filePath);
}

function runBuildOrRun(document, action) {
    if (document.languageId !== LANGUAGE_ID || document.isUntitled || document.uri.scheme !== 'file') {
        return;
    }

    if (refuseInRestrictedMode(action)) {
        return;
    }

    const executable = findCompiler(document.uri, 'build');
    if (!executable) {
        outputChannel.appendLine(`Cannot ${action}: the full zirk executable was not found.`);
        outputChannel.appendLine('Build it with the backend feature enabled, e.g. `cargo build -p zirk-cli --bin zirk`.');
        return;
    }

    const filePath = document.uri.fsPath;
    if (action === 'run') {
        runInTerminal(executable, document);
        return;
    }

    const commandName = 'Zirk: Build File';
    outputChannel.appendLine(`> ${executable} ${action} ${filePath}`);

    const child = spawn(executable, [action, filePath], {
        cwd: path.dirname(filePath),
    });

    let stdout = '';
    let stderr = '';

    child.stdout.on('data', chunk => {
        const text = chunk.toString();
        stdout += text;
        outputChannel.append(text);
    });

    child.stderr.on('data', chunk => {
        const text = chunk.toString();
        stderr += text;
        outputChannel.append(text);
    });

    child.on('error', error => {
        vscode.window.showErrorMessage(`${commandName} failed: ${error.message}`);
    });

    child.on('close', code => {
        outputChannel.appendLine(`(exit ${code ?? 'unknown'})`);

        if (action === 'build' && code === 0) {
            const builtPath = stdout.trim().split('\n').pop();
            if (builtPath) {
                vscode.window.showInformationMessage(`Built ${builtPath}`);
            }
        }
    });
}

/** Reused across runs; recreated when the user closes the panel. */
let runTerminal;

function registerExecutableResolver(context) {
    activeWorkspaceTools.clear();
    workspaceToolItem = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 0);
    workspaceToolItem.text = '$(tools) Zirk: workspace build';
    executables = createExecutableResolver({
        vscode,
        memento: context.workspaceState,
        log: message => outputChannel.appendLine(message),
        onActive: executable => {
            if (!activeWorkspaceTools.has(executable)) {
                activeWorkspaceTools.add(executable);
                outputChannel.appendLine(`Using workspace executable: ${executable}`);
            }
            workspaceToolItem.tooltip = `Running from this workspace:\n${[...activeWorkspaceTools].join('\n')}`;
            workspaceToolItem.show();
        },
        onConfirmed: executable => {
            if (path.basename(executable).startsWith('zirk-lsp')) {
                const reload = 'Reload Window';
                vscode.window.showInformationMessage(`Reload to start the language server ${executable}`, reload)
                    .then(choice => choice === reload && vscode.commands.executeCommand('workbench.action.reloadWindow'));
                return;
            }
            vscode.window.showInformationMessage(`Zirk now uses ${executable} in this workspace.`);
            const document = vscode.window.activeTextEditor?.document;
            if (document) {
                checkDocument(document);
            }
        },
    });
    const resetCommand = vscode.commands.registerCommand('zirk.resetWorkspaceExecutables', async () => {
        await executables.reset();
        activeWorkspaceTools.clear();
        workspaceToolItem.hide();
        vscode.window.showInformationMessage('Zirk forgot the workspace executables confirmed here. Reload the window to apply it to running services.');
    });
    context.subscriptions.push(workspaceToolItem, resetCommand);
}

/** Restricted Mode covers commands that execute the workspace's own program. */
function refuseInRestrictedMode(action) {
    if (vscode.workspace.isTrusted !== false) {
        return false;
    }
    vscode.window.showWarningMessage(`Zirk cannot ${action} in Restricted Mode. Trust this workspace first.`);
    return true;
}

function shellQuote(value) {
    return `'${value.replace(/'/g, `'\\''`)}'`;
}

/** Runs `zirk run <file>` in an integrated terminal, like the Python play button. */
async function runInTerminal(executable, document) {
    if (document.isDirty) {
        await document.save();
    }
    if (!runTerminal || runTerminal.exitStatus !== undefined) {
        runTerminal = vscode.window.createTerminal({ name: 'Zirk', cwd: path.dirname(document.uri.fsPath) });
    }
    runTerminal.show();
    runTerminal.sendText(`${shellQuote(executable)} run ${shellQuote(document.uri.fsPath)}`);
}

/**
 * Finds the `zirk-lsp` executable: `zirk.lspPath`, a confirmed workspace
 * build, the server shipped with the installed compiler, the extension's
 * bundled binary, then PATH. The compiler's own server comes first so that the
 * editor and `zirk check` always agree.
 */
function findLanguageServer(context) {
    const folders = vscode.workspace.workspaceFolders?.map(folder => folder.uri)
        ?? [vscode.Uri.file(process.cwd())];
    const config = vscode.workspace.getConfiguration(CONFIG_SECTION, folders[0]);
    const executableName = process.platform === 'win32' ? 'zirk-lsp.exe' : 'zirk-lsp';
    return executables.resolve({
        setting: 'lspPath',
        configured: config.get('lspPath', ''),
        installed: [...besideCompiler('zirk-lsp'), path.join(context.extensionPath, 'bin', executableName)],
        names: ['zirk-lsp'],
        roots: [...new Set(folders.flatMap(collectSearchRoots))],
    });
}

/**
 * Stages an extension-bundled native executable in extension-owned global
 * storage before launching it. Devin can SIGKILL a process started directly
 * from its managed extension directory, even when that same binary runs from
 * a workspace or temporary directory. Configured, workspace, and PATH
 * executables keep their original locations.
 */
function stageBundledExecutable(context, executable, label) {
    const bundledDirectory = path.resolve(context.extensionPath, 'bin');
    const resolvedExecutable = path.resolve(executable);
    if (path.dirname(resolvedExecutable) !== bundledDirectory) {
        return executable;
    }

    const storageDirectory = context.globalStorageUri?.fsPath ?? context.globalStoragePath;
    if (!storageDirectory) {
        outputChannel.appendLine(`Extension storage is unavailable; launching bundled ${label} in place.`);
        return executable;
    }

    const digest = crypto.createHash('sha256')
        .update(fs.readFileSync(executable))
        .digest('hex')
        .slice(0, 16);
    const runtimeDirectory = path.join(storageDirectory, 'native-tools', digest);
    const stagedExecutable = path.join(runtimeDirectory, path.basename(executable));
    if (!fs.existsSync(stagedExecutable)) {
        fs.mkdirSync(runtimeDirectory, { recursive: true });
        const temporaryExecutable = `${stagedExecutable}.${process.pid}.${Date.now()}.tmp`;
        try {
            fs.copyFileSync(executable, temporaryExecutable);
            fs.chmodSync(temporaryExecutable, 0o755);
            try {
                fs.renameSync(temporaryExecutable, stagedExecutable);
            } catch (error) {
                if (!fs.existsSync(stagedExecutable)) {
                    throw error;
                }
                fs.rmSync(temporaryExecutable, { force: true });
            }
        } catch (error) {
            fs.rmSync(temporaryExecutable, { force: true });
            throw error;
        }
    }

    outputChannel.appendLine(`Using bundled ${label} from extension storage: ${stagedExecutable}`);
    return stagedExecutable;
}

function registerDebugAdapter(context) {
    const configurationProvider = vscode.debug.registerDebugConfigurationProvider('zirk', {
        provideDebugConfigurations(folder) {
            const program = vscode.window.activeTextEditor?.document.languageId === LANGUAGE_ID
                ? vscode.window.activeTextEditor.document.uri.fsPath
                : '${file}';
            return [{
                type: 'zirk',
                request: 'launch',
                name: 'Debug Zirk program (interpreter)',
                program,
                target: 'interpreter',
                cwd: folder?.uri.fsPath,
                stopOnEntry: false,
            }, {
                type: 'zirk',
                request: 'launch',
                name: 'Debug Zirk program (native)',
                program,
                target: 'native',
                cwd: folder?.uri.fsPath,
                stopOnEntry: false,
            }];
        },
        async resolveDebugConfiguration(folder, configuration) {
            const active = vscode.window.activeTextEditor?.document;
            const resolved = { ...configuration };
            if (!resolved.program && active?.languageId === LANGUAGE_ID) {
                resolved.program = active.uri.fsPath;
            }
            if (!resolved.cwd && folder) {
                resolved.cwd = folder.uri.fsPath;
            }
            if (!resolved.program) {
                vscode.window.showErrorMessage('Zirk debugging requires a .zrk program. Open a Zirk file or set "program" in launch.json.');
                return undefined;
            }
            return resolved;
        },
        // VS Code substitutes variables such as `${workspaceFolder}` only
        // after resolveDebugConfiguration. Native compilation needs a real
        // source and working-directory path, so defer the build to this hook.
        async resolveDebugConfigurationWithSubstitutedVariables(folder, configuration) {
            const resolved = { ...configuration };
            if (!resolved.program) {
                vscode.window.showErrorMessage('Zirk debugging requires a .zrk program. Open a Zirk file or set "program" in launch.json.');
                return undefined;
            }

            if (resolved.target === 'native') {
                const sourcePath = path.resolve(resolved.program);
                const sourceDocument = vscode.workspace.textDocuments.find(document =>
                    document.uri.scheme === 'file' && document.uri.fsPath === sourcePath);
                if (sourceDocument?.isDirty && !await sourceDocument.save()) {
                    vscode.window.showErrorMessage('Save the Zirk source file before starting a native debug session.');
                    return undefined;
                }
                const compiler = findCompiler(vscode.Uri.file(sourcePath), 'build');
                if (!compiler) {
                    const message = 'The Zirk compiler was not found. Install Zirk, add it to PATH, or set zirk.executablePath.';
                    outputChannel?.appendLine(message);
                    vscode.window.showErrorMessage(message);
                    return undefined;
                }
                try {
                    const cwd = resolved.cwd || folder?.uri.fsPath || path.dirname(sourcePath);
                    outputChannel?.appendLine(`Building native debug target: source=${sourcePath}, cwd=${cwd}`);
                    const executable = await buildNativeDebugProgram(compiler, sourcePath, cwd);
                    outputChannel?.appendLine(`Native debug executable: ${executable}`);
                    resolved.program = executable;
                    resolved.cwd = cwd;
                } catch (error) {
                    outputChannel?.appendLine(`Native debug build failed: ${error.message}`);
                    vscode.window.showErrorMessage(`Zirk native debug build failed: ${error.message}`);
                    return undefined;
                }
            }
            return resolved;
        },
    });
    const descriptorFactory = vscode.debug.registerDebugAdapterDescriptorFactory('zirk', {
        createDebugAdapterDescriptor(session) {
            if (session.configuration.target === 'native') {
                const executable = findNativeDebugger(session.configuration);
                if (!executable) {
                    const message = 'LLDB DAP was not found. Install Xcode Command Line Tools, add lldb-dap to PATH, or set zirk.nativeDebuggerPath.';
                    outputChannel?.appendLine(message);
                    vscode.window.showErrorMessage(message);
                    return undefined;
                }
                const cwd = session.configuration.cwd
                    || (session.configuration.program ? path.dirname(session.configuration.program) : process.cwd());
                outputChannel?.appendLine(`Native debugger running: ${executable}`);
                return new vscode.DebugAdapterExecutable(executable, [], { cwd });
            }
            const bundledOrConfigured = findDebugAdapter(context, session.configuration);
            let executable;
            try {
                executable = bundledOrConfigured
                    ? stageBundledExecutable(context, bundledOrConfigured, 'zirk-dap')
                    : undefined;
            } catch (error) {
                const message = `The bundled zirk-dap could not be prepared: ${error.message ?? error}`;
                outputChannel?.appendLine(message);
                vscode.window.showErrorMessage(message);
                return undefined;
            }
            if (!executable) {
                const message = 'The zirk-dap executable was not found. Build it with `cargo build -p zirk-dap`, add it to PATH, or set zirk.dapPath.';
                outputChannel?.appendLine(message);
                vscode.window.showErrorMessage(message);
                return undefined;
            }
            const cwd = session.configuration.cwd
                || (session.configuration.program ? path.dirname(session.configuration.program) : process.cwd());
            outputChannel?.appendLine(`zirk-dap running: ${executable}`);
            return new vscode.DebugAdapterExecutable(executable, [], { cwd });
        },
    });
    context.subscriptions.push(configurationProvider, descriptorFactory);
}

function buildNativeDebugProgram(compiler, sourcePath, cwd) {
    return new Promise((resolve, reject) => {
        const workingDirectory = cwd || path.dirname(sourcePath);
        const child = spawn(compiler, ['build', '--debug-info', sourcePath], {
            cwd: workingDirectory,
            stdio: ['ignore', 'pipe', 'pipe'],
        });
        let stdout = '';
        let stderr = '';
        child.stdout.on('data', chunk => { stdout += chunk.toString(); });
        child.stderr.on('data', chunk => { stderr += chunk.toString(); });
        child.on('error', error => {
            reject(new Error(`could not start compiler '${compiler}' from '${workingDirectory}': ${error.message}`));
        });
        child.on('close', code => {
            if (code !== 0) {
                reject(new Error((stderr || stdout || `compiler exited with ${code}`).trim()));
                return;
            }
            const executable = stdout.trim().split(/\r?\n/).at(-1);
            const executablePath = executable
                ? path.resolve(workingDirectory, executable)
                : undefined;
            if (!executablePath || !fs.existsSync(executablePath)) {
                reject(new Error('the compiler did not produce an executable path'));
                return;
            }
            resolve(executablePath);
        });
    });
}

function findNativeDebugger(configuration) {
    const program = typeof configuration.program === 'string' ? configuration.program : process.cwd();
    const config = vscode.workspace.getConfiguration(CONFIG_SECTION, vscode.Uri.file(program));
    const installed = [];
    if (process.platform === 'darwin') {
        const result = spawnSync('xcrun', ['--find', 'lldb-dap'], { encoding: 'utf8' });
        installed.push(result.status === 0 ? result.stdout.trim() : '');
    }
    return executables.resolve({
        setting: 'nativeDebuggerPath',
        configured: config.get('nativeDebuggerPath', ''),
        installed,
        names: ['lldb-dap', 'lldb-vscode'],
    });
}

function findDebugAdapter(context, configuration) {
    const program = typeof configuration.program === 'string' ? configuration.program : process.cwd();
    const documentUri = vscode.Uri.file(program);
    const config = vscode.workspace.getConfiguration(CONFIG_SECTION, documentUri);
    const executableName = process.platform === 'win32' ? 'zirk-dap.exe' : 'zirk-dap';
    return executables.resolve({
        setting: 'dapPath',
        configured: config.get('dapPath', ''),
        installed: [...besideCompiler('zirk-dap'), path.join(context.extensionPath, 'bin', executableName)],
        names: ['zirk-dap'],
        roots: collectSearchRoots(documentUri),
    });
}

/**
 * Spawns `zirk-lsp` through vscode-languageclient. Returns true when the
 * client is running — the CLI bridge then stays silent for `zirk` documents.
 */
async function startLanguageClient(context) {
    let LanguageClient;
    let LanguageClientState;
    try {
        ({ LanguageClient, State: LanguageClientState } = require('vscode-languageclient/node'));
    } catch (error) {
        setLanguageStatus('$(warning) Zirk: CLI fallback', 'The language client is unavailable; CLI features remain active');
        outputChannel.appendLine(`vscode-languageclient is not bundled: ${error.message}`);
        outputChannel.appendLine('Falling back to the CLI bridge.');
        return false;
    }

    const bundledOrConfigured = findLanguageServer(context);
    if (!bundledOrConfigured) {
        setLanguageStatus('$(warning) Zirk: CLI fallback', 'The language server was not found; CLI features remain active');
        outputChannel.appendLine('No zirk-lsp executable found; falling back to the CLI bridge.');
        outputChannel.appendLine('Build it with `cargo build -p zirk-lsp`.');
        return false;
    }
    let executable;
    try {
        executable = stageBundledExecutable(context, bundledOrConfigured, 'zirk-lsp');
    } catch (error) {
        setLanguageStatus('$(warning) Zirk: CLI fallback', 'The bundled language server could not be prepared; CLI features remain active');
        outputChannel.appendLine(`Bundled zirk-lsp could not be prepared: ${error.message ?? error}`);
        outputChannel.appendLine('Falling back to the CLI bridge.');
        return false;
    }
    outputChannel.appendLine(`Starting zirk-lsp: ${executable}`);

    const client = new LanguageClient(
        'zirk-lsp',
        'Zirk Language Server',
        { command: executable },
        {
            documentSelector: [
                { scheme: 'file', language: LANGUAGE_ID },
                { scheme: 'file', language: INIT_LANGUAGE_ID },
            ],
            middleware: {
                handleDiagnostics(uri, diagnostics, next) {
                    const key = uri.toString();
                    lspDiagnostics.set(key, diagnostics);
                    const active = vscode.window.activeTextEditor?.document;
                    if (active?.languageId === LANGUAGE_ID && active.uri.toString() === key) {
                        updateStatusBarForDocument(active);
                    }
                    next(uri, diagnostics);
                }
            }
        }
    );
    setLanguageStatus('$(sync~spin) Zirk: Starting', 'Starting the Zirk language server');

    try {
        await client.start();
    } catch (error) {
        setLanguageStatus('$(warning) Zirk: CLI fallback', 'The language server failed to start; CLI features remain active');
        outputChannel.appendLine(`zirk-lsp failed to start: ${error.message ?? error}`);
        outputChannel.appendLine('Falling back to the CLI bridge.');
        return false;
    }

    context.subscriptions.push({ dispose: () => client.stop() });
    languageClient = client;
    client.onDidChangeState(event => {
        if (event.newState === LanguageClientState.Stopped) {
            setLanguageStatus('$(error) Zirk: LSP failed', 'The language server stopped unexpectedly');
            outputChannel.appendLine('zirk-lsp stopped unexpectedly; restart the editor or language server.');
        }
    });
    const watchWorkspaceFolder = folder => {
        const disposables = [];
        const patterns = ['**/*.zrk', '**/.zkinit', '**/zirk.lock'];
        const fileChangeTypes = {
            create: vscode.FileChangeType.Created,
            change: vscode.FileChangeType.Changed,
            delete: vscode.FileChangeType.Deleted,
        };
        for (const pattern of patterns) {
            const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(folder, pattern));
            for (const [eventName, changeType] of Object.entries(fileChangeTypes)) {
                const subscription = watcher[`onDid${eventName[0].toUpperCase()}${eventName.slice(1)}`](uri => {
                    client.sendNotification('workspace/didChangeWatchedFiles', {
                        changes: [{ uri: uri.toString(), type: changeType }]
                    }).catch(error => outputChannel.appendLine(`Could not notify zirk-lsp about ${uri.fsPath}: ${error.message ?? error}`));
                });
                disposables.push(subscription);
            }
            disposables.push(watcher);
        }
        return vscode.Disposable.from(...disposables);
    };
    const workspaceWatchers = new Map();
    const addWorkspaceFolder = folder => {
        const key = folder.uri.toString();
        if (workspaceWatchers.has(key)) {
            return;
        }
        const watcher = watchWorkspaceFolder(folder.uri);
        workspaceWatchers.set(key, watcher);
        context.subscriptions.push(watcher);
    };
    for (const folder of vscode.workspace.workspaceFolders || []) {
        addWorkspaceFolder(folder);
    }
    context.subscriptions.push(vscode.workspace.onDidChangeWorkspaceFolders(event => {
        for (const folder of event.removed) {
            const key = folder.uri.toString();
            workspaceWatchers.get(key)?.dispose();
            workspaceWatchers.delete(key);
        }
        for (const folder of event.added) {
            addWorkspaceFolder(folder);
        }
    }));
    outputChannel.appendLine(`zirk-lsp running: ${executable}`);
    return true;
}

function collectSearchRoots(documentUri) {
    const roots = [];
    const workspaceFolder = vscode.workspace.getWorkspaceFolder(documentUri);
    if (workspaceFolder) {
        roots.push(workspaceFolder.uri.fsPath);
    }

    let dir = path.dirname(documentUri.fsPath);
    for (let i = 0; i < 8; i += 1) {
        roots.push(dir);
        const parent = path.dirname(dir);
        if (parent === dir) {
            break;
        }
        dir = parent;
    }

    return [...new Set(roots)];
}

function findCompiler(documentUri, mode, roots = collectSearchRoots(documentUri)) {
    const config = vscode.workspace.getConfiguration(CONFIG_SECTION, documentUri);
    return executables.resolve({
        setting: 'executablePath',
        configured: config.get('executablePath', ''),
        names: mode === 'check' ? ['zirk-check', 'zirk'] : ['zirk'],
        roots,
    });
}

function runCheck(document, executable, filePath, cleanup) {
    const baseName = path.basename(executable, path.extname(executable));
    const isZirkCheck = baseName === 'zirk-check';
    const args = isZirkCheck ? [filePath, '--json'] : ['check', '--json', filePath];

    outputChannel.appendLine(`> ${executable} ${args.join(' ')}`);

    const child = spawn(executable, args, {
        cwd: path.dirname(filePath),
    });

    let stderr = '';
    let stdout = '';

    child.stdout.on('data', chunk => {
        const text = chunk.toString();
        stdout += text;
        outputChannel.append(text);
    });

    child.stderr.on('data', chunk => {
        const text = chunk.toString();
        stderr += text;
    });

    child.on('error', error => {
        outputChannel.appendLine(`Failed to run the Zirk compiler: ${error.message}`);
        updateStatusBar(document.uri, false, 'check failed');
        if (cleanup) {
            cleanup();
        }
    });

    child.on('close', code => {
        if (stderr) {
            outputChannel.append(stderr);
        }
        outputChannel.appendLine(`(exit ${code ?? 'unknown'})`);

        const diagnostics = parseDiagnostics(document, stderr);
        diagnosticCollection.set(document.uri, diagnostics);

        if (code === 0 && diagnostics.length === 0) {
            updateStatusBar(document.uri, true, 'OK');
        } else if (diagnostics.length > 0) {
            const count = diagnostics.filter(d => d.severity === vscode.DiagnosticSeverity.Error).length;
            const label = count === 1 ? '1 error' : `${count} errors`;
            updateStatusBar(document.uri, false, label);
        } else {
            updateStatusBar(document.uri, false, 'check failed');
        }

        refreshTypeMap(document, executable, filePath);

        if (cleanup) {
            cleanup();
        }
    });
}

/**
 * Refreshes the cached type map for `document` by invoking the same
 * executable the diagnostic check used, with `--types` (`editor-cli-bridge`).
 * A failed or malformed response leaves the previous cache in place — the
 * bridge reports no hover rather than an incorrect one.
 */
function refreshTypeMap(document, executable, filePath) {
    const baseName = path.basename(executable, path.extname(executable));
    const isZirkCheck = baseName === 'zirk-check';
    const args = isZirkCheck ? [filePath, '--types'] : ['check', '--types', filePath];

    const child = spawn(executable, args, {
        cwd: path.dirname(filePath),
    });

    let stdout = '';
    child.stdout.on('data', chunk => {
        stdout += chunk.toString();
    });

    child.on('error', () => {
        // keep the previous map
    });
    child.on('close', code => {
        if (code !== 0 || !stdout.trim()) {
            return;
        }
        let parsed;
        try {
            parsed = JSON.parse(stdout);
        } catch {
            return;
        }
        if (!parsed || !Array.isArray(parsed.types)) {
            return;
        }
        const entries = parsed.types.filter(entry =>
            entry
            && typeof entry.start === 'number'
            && typeof entry.end === 'number'
            && typeof entry.kind === 'string'
            && typeof entry.type === 'string'
        );
        typeMaps.set(document.uri.toString(), entries);
    });
}

/**
 * Answers a hover from the cached `zirk check --types` map: the smallest
 * span containing the position wins, declaration kinds beat expressions on
 * a tie (`editor-cli-bridge`, "Hover mapping").
 */
function provideTypeHover(document, position) {
    const entries = typeMaps.get(document.uri.toString());
    if (!entries) {
        return undefined;
    }

    const offset = document.offsetAt(position);
    let best;
    for (const entry of entries) {
        if (entry.start > offset || offset > entry.end) {
            continue;
        }
        const better = !best
            || (entry.end - entry.start) < (best.end - best.start)
            || ((entry.end - entry.start) === (best.end - best.start) && best.kind === 'expression');
        if (better) {
            best = entry;
        }
    }
    if (!best) {
        return undefined;
    }

    let display;
    if (best.kind === 'function' && best.name) {
        display = `fn ${best.name}${best.type.slice(2)}`;
    } else if ((best.kind === 'method' || best.kind === 'variable'
        || best.kind === 'parameter' || best.kind === 'field') && best.name) {
        display = best.kind === 'method'
            ? `${best.name}${best.type.slice(2)}`
            : `${best.name}: ${best.type}`;
    } else {
        display = best.type;
    }

    const markdown = new vscode.MarkdownString();
    markdown.appendCodeblock(display, 'zirk');
    if (best.inferred) {
        markdown.appendMarkdown('\n\n*(inferred)*');
    }
    return new vscode.Hover(markdown);
}

function updateStatusBar(documentUri, ok, detail) {
    if (!statusBarItem) {
        return;
    }

    const activeEditor = vscode.window.activeTextEditor;
    if (!activeEditor || activeEditor.document.uri.toString() !== documentUri.toString()) {
        return;
    }

    const icon = ok ? '$(check)' : '$(warning)';
    statusBarItem.text = `${icon} Zirk: ${detail}`;
    statusBarItem.show();
}

function setLanguageStatus(text, tooltip) {
    if (!statusBarItem) {
        return;
    }
    statusBarItem.text = text;
    statusBarItem.tooltip = tooltip;
    statusBarItem.show();
}

function updateStatusBarForDocument(document) {
    if (!statusBarItem) {
        return;
    }

    if (languageClient) {
        const diagnostics = lspDiagnostics.get(document.uri.toString());
        if (diagnostics === undefined) {
            setLanguageStatus('$(sync~spin) Zirk: Indexing', 'Waiting for the language server analysis');
            return;
        }
        const count = diagnostics.filter(d => d.severity === vscode.DiagnosticSeverity.Error).length;
        const warnings = diagnostics.filter(d => d.severity === vscode.DiagnosticSeverity.Warning).length;
        const detail = count > 0 ? `${count} error${count === 1 ? '' : 's'}`
            : warnings > 0 ? `${warnings} warning${warnings === 1 ? '' : 's'}` : 'Ready';
        setLanguageStatus(`${count || warnings ? '$(warning)' : '$(check)'} Zirk: ${detail}`, 'Diagnostics and semantic information are current');
        return;
    }

    const existing = diagnosticCollection.get(document.uri);
    if (!existing || existing.length === 0) {
        statusBarItem.text = '$(check) Zirk: OK';
    } else {
        const count = existing.filter(d => d.severity === vscode.DiagnosticSeverity.Error).length;
        const label = count === 1 ? '1 error' : `${count} errors`;
        statusBarItem.text = `$(warning) Zirk: ${label}`;
    }
    statusBarItem.show();
}

function parseDiagnostics(document, stderr) {
    const text = stderr.trim();
    if (!text) {
        return [];
    }

    let items;
    try {
        items = JSON.parse(text);
    } catch (error) {
        outputChannel.appendLine(`Could not parse compiler output as JSON: ${error.message}`);
        return [];
    }

    if (!Array.isArray(items)) {
        outputChannel.appendLine('Compiler output was not a JSON array of diagnostics.');
        return [];
    }

    return items
        .map(item => diagnosticFromJson(document, item))
        .filter(diagnostic => diagnostic !== undefined);
}

function diagnosticFromJson(document, item) {
    if (!item || typeof item.message !== 'string') {
        return undefined;
    }

    const severity = item.severity === 'error'
        ? vscode.DiagnosticSeverity.Error
        : vscode.DiagnosticSeverity.Warning;

    const range = locationToRange(document, item.location);
    let message = item.message;
    if (item.cause) {
        message += `\n\ncause: ${item.cause}`;
    }
    if (item.help) {
        message += `\n\nhelp: ${item.help}`;
    }

    const diagnostic = new vscode.Diagnostic(range, message, severity);
    diagnostic.source = DIAGNOSTIC_SOURCE;
    if (item.code) {
        diagnostic.code = item.code;
    }
    return diagnostic;
}

function locationToRange(document, location) {
    if (!location || typeof location.line !== 'number' || typeof location.column !== 'number') {
        return new vscode.Range(0, 0, 0, 0);
    }

    const lineIndex = Math.max(0, location.line - 1);
    if (lineIndex >= document.lineCount) {
        const lastLine = Math.max(0, document.lineCount - 1);
        const lastText = document.lineAt(lastLine).text;
        return new vscode.Range(lastLine, 0, lastLine, lastText.length);
    }

    const lineText = document.lineAt(lineIndex).text;
    const charCount = Array.from(lineText).length;
    let charIndex = Math.max(0, location.column - 1);

    if (charIndex >= charCount) {
        charIndex = Math.max(0, charCount - 1);
    }

    const startOffset = charToUtf16Offset(lineText, charIndex);
    const endOffset = charToUtf16Offset(lineText, charIndex + 1);
    return new vscode.Range(lineIndex, startOffset, lineIndex, endOffset);
}

function charToUtf16Offset(text, charIndex) {
    let offset = 0;
    let remaining = charIndex;
    for (const ch of text) {
        if (remaining <= 0) {
            break;
        }
        remaining--;
        offset += ch.length;
    }
    return offset;
}

function provideZirkTasks() {
    const workspaceFolder = vscode.workspace.workspaceFolders?.[0];
    if (!workspaceFolder) {
        return [];
    }

    const tasks = [];
    for (const action of ['build', 'run']) {
        const definition = {
            type: 'zirk',
            task: action,
        };
        const task = new vscode.Task(
            definition,
            workspaceFolder,
            `${action} current file`,
            'zirk',
            undefined
        );
        task.group = action === 'build' ? vscode.TaskGroup.Build : undefined;
        tasks.push(task);
    }
    return tasks;
}

function resolveZirkTask(task) {
    if (task.definition.type !== 'zirk') {
        return undefined;
    }

    const workspaceFolder = vscode.workspace.workspaceFolders?.[0];
    if (!workspaceFolder) {
        return undefined;
    }

    const action = task.definition.task;
    if (action !== 'build' && action !== 'run') {
        return undefined;
    }
    if (refuseInRestrictedMode(action)) {
        return undefined;
    }

    const executable = findCompiler(workspaceFolder.uri, 'build', [workspaceFolder.uri.fsPath]);
    if (!executable) {
        return undefined;
    }

    const command = `"${executable}" ${action} \${fileBasenameNoExtension}`;
    const execution = new vscode.ShellExecution(command, {
        cwd: workspaceFolder.uri.fsPath,
    });

    const resolved = new vscode.Task(
        task.definition,
        workspaceFolder,
        task.name || `${action} current file`,
        'zirk',
        execution
    );
    resolved.group = action === 'build' ? vscode.TaskGroup.Build : undefined;
    return resolved;
}

module.exports = {
    activate,
    deactivate
};
