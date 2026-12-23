import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';

const STYLES = [
    {id: 'vu', label: 'Spectrum Bars'},
    {id: 'mirror', label: 'Winamp Mirror'},
    {id: 'fire', label: 'Audio Fire'},
    {id: 'scope', label: 'Oscilloscope'},
    {id: 'tunnel', label: 'Milkdrop'},
    {id: 'rain', label: 'Matrix Rain'},
    {id: 'headbopper', label: 'Headbopper'},
];

const LEGACY_STYLE_MAP = {
    synth: 'vu',
    theme: 'vu',
    rooster: 'headbopper',
    shades: 'headbopper',
};

const TARGETS = [
    {id: 'both', label: 'Both (Screen + Keys)'},
    {id: 'screen', label: 'Screen Only'},
    {id: 'keys', label: 'Keys Only'},
];

const SLEEP_PRESETS = [
    {id: '120', label: '2 minutes'},
    {id: '600', label: '10 minutes'},
    {id: 'off', label: 'Never (∞)'},
];

function normalizeStyleId(id) {
    const mapped = LEGACY_STYLE_MAP[id] ?? id;
    return STYLES.some(s => s.id === mapped) ? mapped : STYLES[0].id;
}

function resolveBinary(settings) {
    const configured = settings.get_string('binary-path').trim();
    if (configured.length > 0)
        return configured;

    const localBin = GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'ctrl87']);
    if (GLib.file_test(localBin, GLib.FileTest.IS_EXECUTABLE))
        return localBin;

    return 'ctrl87';
}

const SpectrumMenuToggle = GObject.registerClass(
class SpectrumMenuToggle extends QuickSettings.QuickMenuToggle {
    _init(settings, callbacks) {
        super._init({
            title: 'CTRL87 Spectrum',
            iconName: 'audio-x-generic-symbolic',
            toggleMode: true,
        });

        this._settings = settings;
        this._callbacks = callbacks;
        this._styleItems = new Map();
        this._targetItems = new Map();
        this._sleepItems = new Map();

        this.menu.setHeader('audio-x-generic-symbolic', 'CTRL87 Audio Spectrum', '16×12 screen & per-key visualizer');

        this._styleSection = new PopupMenu.PopupMenuSection();
        this.menu.addMenuItem(this._styleSection);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem('Target'));

        const targetSection = new PopupMenu.PopupMenuSection();
        for (const t of TARGETS) {
            const item = new PopupMenu.PopupMenuItem(t.label);
            item.connect('activate', () => {
                this._settings.set_string('target', t.id);
                if (this._settings.get_boolean('enabled'))
                    this._callbacks.onRestart();
                this.syncFromSettings();
            });
            targetSection.addMenuItem(item);
            this._targetItems.set(t.id, item);
        }
        this.menu.addMenuItem(targetSection);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem('Screen Sleep'));

        const sleepSection = new PopupMenu.PopupMenuSection();
        for (const p of SLEEP_PRESETS) {
            const item = new PopupMenu.PopupMenuItem(p.label);
            item.connect('activate', () => {
                this._settings.set_string('sleep-timeout', p.id);
                this._callbacks.onSetSleep(p.id);
                this.syncFromSettings();
            });
            sleepSection.addMenuItem(item);
            this._sleepItems.set(p.id, item);
        }
        this.menu.addMenuItem(sleepSection);

        this.connect('clicked', () => {
            this._settings.set_boolean('enabled', this.checked);
            if (this.checked)
                this._callbacks.onStart();
            else
                this._callbacks.onStop();
            this.syncFromSettings();
        });

        this._visibleChangedId = this._settings.connect('changed::visible-styles', () => {
            this._rebuildStyleMenu();
        });

        this._rebuildStyleMenu();
    }

    _rebuildStyleMenu() {
        this._styleSection.removeAll();
        this._styleItems.clear();

        const visible = new Set(this._settings.get_strv('visible-styles'));
        const shown = STYLES.filter(s => visible.has(s.id));
        const list = shown.length > 0 ? shown : [STYLES[0]];

        for (const s of list) {
            const item = new PopupMenu.PopupMenuItem(s.label);
            item.connect('activate', () => {
                this._settings.set_string('style', s.id);
                if (!this._settings.get_boolean('enabled'))
                    this._settings.set_boolean('enabled', true);
                else
                    this._callbacks.onRestart();
                this.syncFromSettings();
            });
            this._styleSection.addMenuItem(item);
            this._styleItems.set(s.id, item);
        }

        this.syncFromSettings();
    }

    syncFromSettings() {
        const enabled = this._settings.get_boolean('enabled');
        const styleId = normalizeStyleId(this._settings.get_string('style'));
        const targetId = this._settings.get_string('target');
        const sleepId = this._settings.get_string('sleep-timeout');

        this.checked = enabled;
        const styleMeta = STYLES.find(s => s.id === styleId) ?? STYLES[0];
        this.subtitle = enabled ? styleMeta.label : 'Off';

        for (const [id, item] of this._styleItems)
            item.setOrnament(id === styleId ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
        for (const [id, item] of this._targetItems)
            item.setOrnament(id === targetId ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
        for (const [id, item] of this._sleepItems)
            item.setOrnament(id === sleepId ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
    }

    destroy() {
        if (this._visibleChangedId) {
            this._settings.disconnect(this._visibleChangedId);
            this._visibleChangedId = 0;
        }
        super.destroy();
    }
});

const SpectrumIndicator = GObject.registerClass(
class SpectrumIndicator extends QuickSettings.SystemIndicator {
    _init(settings, callbacks) {
        super._init();
        this._toggle = new SpectrumMenuToggle(settings, callbacks);
        this.quickSettingsItems.push(this._toggle);
    }

    syncFromSettings() {
        this._toggle.syncFromSettings();
    }

    destroy() {
        this.quickSettingsItems.forEach(item => item.destroy());
        super.destroy();
    }
});

export default class Ctrl87SpectrumExtension extends Extension {
    enable() {
        this._settings = this.getSettings();
        this._proc = null;

        // Migrate any legacy style ID stored in GSettings (e.g. synth/theme/rooster/shades).
        const storedStyle = this._settings.get_string('style');
        const normalizedStyle = normalizeStyleId(storedStyle);
        if (storedStyle !== normalizedStyle)
            this._settings.set_string('style', normalizedStyle);

        this._indicator = new SpectrumIndicator(this._settings, {
            onStart: () => this._startWorker(),
            onStop: () => this._stopWorker(true),
            onRestart: () => {
                this._stopWorker(false);
                this._startWorker();
            },
            onSetSleep: timeout => this._setSleepTimeout(timeout),
        });
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator);

        if (this._settings.get_boolean('enabled'))
            this._startWorker();
    }

    disable() {
        this._stopWorker(true);
        if (this._indicator) {
            this._indicator.destroy();
            this._indicator = null;
        }
        this._settings = null;
    }

    _setSleepTimeout(timeout) {
        if (!this._settings)
            return;
        const bin = resolveBinary(this._settings);
        const argv = [bin, 'config', 'power', '--off-after', timeout];
        try {
            Gio.Subprocess.new(
                argv,
                Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE,
            );
        } catch (e) {
            console.error(`ctrl87-spectrum: failed to run ${argv.join(' ')}: ${e}`);
        }
    }

    _startWorker() {
        this._stopWorker(false);
        const bin = resolveBinary(this._settings);
        const style = normalizeStyleId(this._settings.get_string('style'));
        const target = this._settings.get_string('target') || 'both';
        const argv = [bin, 'spectrum', '--style', style, '--target', target, '--transport', 'auto'];

        try {
            const proc = Gio.Subprocess.new(argv, Gio.SubprocessFlags.NONE);
            this._proc = proc;
            proc.wait_async(null, (p, res) => {
                try {
                    p.wait_finish(res);
                } catch (_e) {
                    // Cancelled or killed intentionally.
                }
                if (this._proc === p) {
                    this._proc = null;
                    if (this._settings && this._settings.get_boolean('enabled')) {
                        this._settings.set_boolean('enabled', false);
                        this._indicator?.syncFromSettings();
                    }
                }
            });
        } catch (e) {
            console.error(`ctrl87-spectrum: failed to launch ${argv.join(' ')}: ${e}`);
            this._settings.set_boolean('enabled', false);
            this._indicator?.syncFromSettings();
        }
    }

    _stopWorker(clearDisplay) {
        const proc = this._proc;
        this._proc = null;
        if (proc) {
            try {
                proc.force_exit();
            } catch (_e) {
                // Already exited.
            }
        }
        if (clearDisplay && this._settings) {
            const bin = resolveBinary(this._settings);
            try {
                Gio.Subprocess.new(
                    [bin, 'spectrum', '--off', '--transport', 'auto'],
                    Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE,
                );
            } catch (_e) {
                // Best-effort instant clear; firmware also times out in 2 s.
            }
        }
    }
}
