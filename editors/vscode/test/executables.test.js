// Which executables the extension launches, driven through `activate` with the
// VS Code API and process creation replaced by recorders.

const { test, beforeEach, afterEach } = require('node:test');
const assert = require('node:assert/strict');
const Module = require('node:module');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const extensionPath = path.resolve(__dirname, '..');
const manifest = require('../package.json');

let temporary;
let savedPath;

beforeEach(() => {
    temporary = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'zirk-vscode-')));
    savedPath = process.env.PATH;
});

afterEach(() => {
    process.env.PATH = savedPath;
    fs.rmSync(temporary, { recursive: true, force: true });
});

const onPath = name => (process.platform === 'win32' ? `${name}.exe` : name);

function file(...parts) {
    const target = path.join(temporary, ...parts);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, '');
    return target;
}

/** A value that accepts any property access or call, for the API surface under no test. */
function anything(overrides = {}) {
    return new Proxy(function () {}, {
        get(_, key) {
            if (key in overrides) {
                return overrides[key];
            }
            if (key === 'then' || typeof key === 'symbol') {
                return undefined;
            }
            overrides[key] = anything();
            return overrides[key];
        },
        set(_, key, value) {
            overrides[key] = value;
            return true;
        },
        apply: () => anything(),
        construct: () => anything(),
    });
}

const settle = () => new Promise(resolve => setImmediate(resolve));

async function open({ folders, trusted = true, settings = {}, answer, state = new Map() }) {
    const spawned = [];
    const prompts = [];
    const servers = [];
    const commands = new Map();
    let debugFactory;

    const uri = fsPath => ({ scheme: 'file', fsPath, toString: () => `file://${fsPath}` });
    const workspaceFolders = folders.map(folder => ({ uri: uri(folder) }));
    const vscode = anything({
        Uri: { file: uri },
        DebugAdapterExecutable: class {
            constructor(command) {
                this.command = command;
            }
        },
        window: anything({
            activeTextEditor: undefined,
            showWarningMessage: async (message, ...choices) => {
                prompts.push(message);
                return choices.length ? answer : undefined;
            },
            showInformationMessage: async () => undefined,
        }),
        workspace: anything({
            isTrusted: trusted,
            workspaceFolders,
            textDocuments: [],
            getWorkspaceFolder: target => workspaceFolders.find(folder =>
                target.fsPath === folder.uri.fsPath || target.fsPath.startsWith(folder.uri.fsPath + path.sep)),
            getConfiguration: () => ({
                get: (key, fallback) => (key in settings ? settings[key] : fallback),
                update: async () => {},
            }),
        }),
        commands: anything({
            registerCommand: (name, run) => commands.set(name, run),
        }),
        debug: anything({
            registerDebugAdapterDescriptorFactory: (_, factory) => {
                debugFactory = factory;
            },
        }),
    });

    const child = () => ({ stdout: { on() {} }, stderr: { on() {} }, on() {} });
    const fakes = {
        vscode,
        'node:child_process': {
            spawn: executable => {
                spawned.push(executable);
                return child();
            },
            spawnSync: () => ({ status: 1, stdout: '' }),
        },
        'vscode-languageclient/node': {
            State: {},
            LanguageClient: class {
                constructor(_id, _name, server) {
                    servers.push(server.command);
                }

                async start() {
                    throw new Error('not started in tests');
                }
            },
        },
    };

    const load = Module._load;
    Module._load = function (request, ...rest) {
        return request in fakes ? fakes[request] : load.call(this, request, ...rest);
    };
    try {
        for (const source of ['extension.js', 'executables.js']) {
            delete require.cache[path.join(extensionPath, source)];
        }
        await require('../extension').activate({
            extensionPath: path.join(temporary, 'extension'),
            subscriptions: [],
            workspaceState: {
                get: (key, fallback) => (state.has(key) ? state.get(key) : fallback),
                update: async (key, value) => (value === undefined ? state.delete(key) : state.set(key, value)),
            },
        });
    } finally {
        Module._load = load;
    }

    const run = async (command, document) => {
        vscode.window.activeTextEditor = {
            document: {
                languageId: 'zirk',
                isUntitled: false,
                isDirty: false,
                uri: uri(document),
                getText: () => '',
            },
        };
        await commands.get(command)();
        await settle();
    };
    const adapter = async (program, target = 'interpreter') => {
        const descriptor = debugFactory.createDebugAdapterDescriptor({ configuration: { program, target } });
        await settle();
        return descriptor?.command;
    };

    return { spawned, prompts, servers, state, run, adapter };
}

function project(name = 'project', tools = ['zirk', 'zirk-check', 'zirk-lsp', 'zirk-dap']) {
    const root = path.join(temporary, name);
    const source = file(name, 'main.zrk');
    const built = Object.fromEntries(tools.map(tool => [tool, file(name, 'target', 'debug', tool)]));
    return { root, source, built };
}

function install(...tools) {
    const installed = Object.fromEntries(tools.map(tool => [tool, file('installed', onPath(tool))]));
    process.env.PATH = path.join(temporary, 'installed');
    return installed;
}

test('a compiler shipped in the workspace is not run without confirmation', async () => {
    const { root, source, built } = project();
    const installed = install('zirk', 'zirk-check', 'zirk-lsp', 'zirk-dap');

    const session = await open({ folders: [root] });
    await session.run('zirk.check', source);
    await session.run('zirk.build', source);

    assert.deepEqual(session.spawned, [installed['zirk-check'], installed.zirk]);
    assert.deepEqual(session.servers, [installed['zirk-lsp']]);
    assert.equal(await session.adapter(source), installed['zirk-dap']);
    assert.ok(session.prompts.some(prompt => prompt.includes(built['zirk-check'])));
});

test('the tools shipped with the installed compiler win over the bundled ones', { skip: process.platform === 'win32' }, async () => {
    const { root, source } = project('project', []);
    const compiler = file('zirk', 'bin', 'zirk');
    const server = file('zirk', 'bin', 'zirk-lsp');
    const debugAdapter = file('zirk', 'bin', 'zirk-dap');
    file('extension', 'bin', 'zirk-lsp');
    file('extension', 'bin', 'zirk-dap');
    fs.mkdirSync(path.join(temporary, 'links'));
    fs.symlinkSync(compiler, path.join(temporary, 'links', 'zirk'));
    process.env.PATH = path.join(temporary, 'links');

    const session = await open({ folders: [root] });

    assert.deepEqual(session.servers, [server]);
    assert.equal(await session.adapter(source), debugAdapter);
});

test('a server next to a compiler inside the workspace needs confirmation', { skip: process.platform === 'win32' }, async () => {
    const { root, built } = project('project', ['zirk', 'zirk-lsp']);
    fs.mkdirSync(path.join(temporary, 'links'));
    fs.symlinkSync(built.zirk, path.join(temporary, 'links', 'zirk'));
    process.env.PATH = path.join(temporary, 'links');

    const session = await open({ folders: [root] });

    assert.deepEqual(session.servers, []);
});

test('a confirmed path is used and remembered for the workspace', async () => {
    const { root, source, built } = project();
    install('zirk', 'zirk-check');
    const state = new Map();

    const first = await open({ folders: [root], state, answer: 'Use Workspace Executable' });
    await first.run('zirk.build', source);
    await first.run('zirk.build', source);
    assert.equal(first.spawned.at(-1), built.zirk);

    const second = await open({ folders: [root], state });
    await second.run('zirk.build', source);
    assert.deepEqual(second.spawned, [built.zirk]);
    assert.ok(!second.prompts.some(prompt => prompt.includes(built.zirk)));
});

test('a declined path stays unused and is asked about once', async () => {
    const { root, source, built } = project('project', ['zirk']);
    const installed = install('zirk');

    const session = await open({ folders: [root], answer: 'Keep Installed' });
    await session.run('zirk.build', source);
    await session.run('zirk.build', source);

    assert.deepEqual(session.spawned, [installed.zirk, installed.zirk]);
    assert.equal(session.prompts.filter(prompt => prompt.includes(built.zirk)).length, 1);
});

test('confirmation in one folder of a multi-root workspace does not cover another', async () => {
    const first = project('first', ['zirk']);
    const second = project('second', ['zirk']);
    const installed = install('zirk');
    const state = new Map([['zirk.executableDecisions', { [first.built.zirk]: true }]]);

    const session = await open({ folders: [first.root, second.root], state });
    await session.run('zirk.build', first.source);
    await session.run('zirk.build', second.source);

    assert.deepEqual(session.spawned, [first.built.zirk, installed.zirk]);
});

test('a PATH entry inside the workspace needs confirmation', async () => {
    const { root, source } = project('project', []);
    const inside = file('project', 'bin', onPath('zirk'));
    const debuggerInside = file('project', 'bin', onPath('lldb-dap'));
    const installed = install('zirk');
    process.env.PATH = [path.dirname(inside), process.env.PATH].join(path.delimiter);

    const session = await open({ folders: [root] });
    await session.run('zirk.build', source);

    assert.deepEqual(session.spawned, [installed.zirk]);
    assert.equal(await session.adapter(source, 'native'), undefined);
    assert.ok(session.prompts.some(prompt => prompt.includes(debuggerInside)));
});

test('a PATH link that leads into the workspace needs confirmation', { skip: process.platform === 'win32' }, async () => {
    const { root, source, built } = project('project', ['zirk']);
    fs.mkdirSync(path.join(temporary, 'links'));
    fs.symlinkSync(built.zirk, path.join(temporary, 'links', 'zirk'));
    process.env.PATH = path.join(temporary, 'links');

    const session = await open({ folders: [root] });
    await session.run('zirk.build', source);

    assert.deepEqual(session.spawned, []);
});

test('relative PATH entries and relative settings are ignored', async () => {
    const { root, source } = project('project', []);
    const installed = install('zirk');
    file('project', onPath('zirk'));
    const relative = path.relative(process.cwd(), root);
    process.env.PATH = [relative, process.env.PATH].join(path.delimiter);

    const session = await open({ folders: [root], settings: { executablePath: path.join(relative, onPath('zirk')) } });
    await session.run('zirk.build', source);

    assert.deepEqual(session.spawned, [installed.zirk]);
});

test('Restricted Mode ignores confirmed workspace tools and refuses to build', async () => {
    const { root, source, built } = project();
    const installed = install('zirk', 'zirk-check', 'zirk-lsp', 'zirk-dap');
    const decisions = Object.fromEntries(Object.values(built).map(tool => [tool, true]));
    const state = new Map([['zirk.executableDecisions', decisions]]);

    const session = await open({ folders: [root], trusted: false, state });
    await session.run('zirk.check', source);
    await session.run('zirk.build', source);
    await session.run('zirk.run', source);

    assert.deepEqual(session.spawned, [installed['zirk-check']]);
    assert.deepEqual(session.servers, [installed['zirk-lsp']]);
    assert.equal(await session.adapter(source), installed['zirk-dap']);
});

test('the manifest keeps executable settings out of workspace control', () => {
    for (const setting of ['executablePath', 'lspPath', 'dapPath', 'nativeDebuggerPath']) {
        assert.equal(manifest.contributes.configuration.properties[`zirk.${setting}`].scope, 'machine', setting);
    }
    assert.equal(manifest.capabilities.untrustedWorkspaces.supported, 'limited');
});
