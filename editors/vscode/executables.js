// Chooses which compiler, language server or debugger the extension launches.
//
// An executable that lives in a build directory or inside the open workspace
// comes with the project, so it only runs after the user confirms that exact
// path for this workspace. Everything else is an installed tool.

const path = require('node:path');
const fs = require('node:fs');

const DECISIONS_KEY = 'zirk.executableDecisions';

function realPath(file) {
    try {
        return fs.realpathSync.native(file);
    } catch {
        return path.resolve(file);
    }
}

function isInside(file, directories) {
    return [path.resolve(file), realPath(file)].some(candidate => directories.some(directory =>
        [path.resolve(directory), realPath(directory)].some(root => {
            const relative = path.relative(root, candidate);
            return relative !== '' && relative !== '..' && !relative.startsWith(`..${path.sep}`)
                && !path.isAbsolute(relative);
        })));
}

function isFile(file) {
    try {
        return fs.statSync(file).isFile();
    } catch {
        return false;
    }
}

/** Every `names` match on PATH. Relative entries resolve against a changing cwd and are skipped. */
function pathMatches(names) {
    const directories = (process.env.PATH || '').split(path.delimiter).filter(entry => path.isAbsolute(entry));
    return names.flatMap(name => {
        const file = process.platform === 'win32' ? `${name}.exe` : name;
        return directories.map(directory => path.join(directory, file)).filter(isFile);
    });
}

/**
 * Copies of `name` shipped next to the installed compiler. PATH usually links
 * only `zirk`, so its companion tools are found through the real location.
 */
function besideCompiler(name) {
    const file = process.platform === 'win32' ? `${name}.exe` : name;
    return [...new Set(pathMatches(['zirk']).map(compiler => path.join(path.dirname(realPath(compiler)), file)))]
        .filter(isFile);
}

function buildOutputs(roots, names) {
    return roots.flatMap(root => names.flatMap(name => ['debug', 'release']
        .map(profile => path.join(root, 'target', profile, name))
        .filter(isFile)));
}

/**
 * `memento` is the extension's workspace state, which the workspace's own files
 * cannot write. `onConfirmed` runs after the user accepts a workspace executable
 * and `onActive` reports each resolution that yields one.
 */
function createExecutableResolver({ vscode, memento, log, onConfirmed, onActive }) {
    const asked = new Set();

    const workspaceRoots = () => (vscode.workspace.workspaceFolders || []).map(folder => folder.uri.fsPath);

    async function ask(executable) {
        asked.add(executable);
        const accept = 'Use Workspace Executable';
        const decline = 'Keep Installed';
        const choice = await vscode.window.showWarningMessage(
            `This workspace contains its own Zirk tool: ${executable}. Run it only if you trust where it came from.`,
            accept,
            decline,
        );
        if (choice !== accept && choice !== decline) {
            return;
        }
        await memento.update(DECISIONS_KEY, {
            ...memento.get(DECISIONS_KEY, {}),
            [executable]: choice === accept,
        });
        if (choice === accept) {
            log(`Confirmed for this workspace: ${executable}`);
            onConfirmed(executable);
        }
    }

    /**
     * `configured` is the machine-scoped setting named `setting`. `installed`
     * lists installed locations in order of preference, before PATH; `roots` are
     * directories whose `target/` may hold a local build.
     */
    function resolve({ setting, configured, installed = [], names, roots = [] }) {
        if (configured) {
            if (path.isAbsolute(configured) && fs.existsSync(configured)) {
                return configured;
            }
            log(`Configured zirk.${setting} is not an existing absolute path: ${configured}`);
        }

        const workspace = workspaceRoots();
        const found = [...installed.filter(file => file && isFile(file)), ...pathMatches(names)];
        const inWorkspace = [...new Set([
            ...buildOutputs(roots, names),
            ...found.filter(file => isInside(file, workspace)),
        ])];
        const fallback = found.find(file => !inWorkspace.includes(file));

        // Restricted Mode never runs workspace executables, confirmed or not.
        if (vscode.workspace.isTrusted === false) {
            return fallback;
        }
        const decisions = memento.get(DECISIONS_KEY, {});
        const confirmed = inWorkspace.find(file => decisions[file] === true);
        if (confirmed) {
            onActive(confirmed);
            return confirmed;
        }
        const [candidate] = inWorkspace;
        if (candidate && decisions[candidate] === undefined && !asked.has(candidate)) {
            ask(candidate).catch(error => log(`Could not record the choice for ${candidate}: ${error.message ?? error}`));
        }
        return fallback;
    }

    async function reset() {
        asked.clear();
        await memento.update(DECISIONS_KEY, undefined);
    }

    return { resolve, reset };
}

module.exports = { besideCompiler, createExecutableResolver };
