import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';

const STYLES = [
    {id: 'vu', label: 'VU Meter'},
    {id: 'synth', label: 'Synthwave'},
    {id: 'theme', label: 'Keyboard Theme'},
];

const TRANSPORTS = [
    {id: 'auto', label: 'Auto (USB → 2.4 GHz)'},
    {id: 'usb', label: 'USB only'},
    {id: 'wireless', label: '2.4 GHz dongle only'},
];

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
        this._transportItems = new Map();

        this.menu.setHeader('audio-x-generic-symbolic', 'CTRL87 Audio Spectrum', '16×12 dot-matrix visualizer');

        const styleSection = new PopupMenu.PopupMenuSection();
        for (const s of STYLES) {
            const item = new PopupMenu.PopupMenuItem(s.label);
            item.connect('activate', () => {
                this._settings.set_string('style', s.id);
                if (!this._settings.get_boolean('enabled'))
                    this._settings.set_boolean('enabled', true);
                else
                    this._callbacks.onRestart();
                this.syncFromSettings();
            });
            styleSection.addMenuItem(item);
            this._styleItems.set(s.id, item);
        }
        this.menu.addMenuItem(styleSection);
        this.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());

        const transportSection = new PopupMenu.PopupMenuSection();
        for (const t of TRANSPORTS) {
            const item = new PopupMenu.PopupMenuItem(t.label);
            item.connect('activate', () => {
                this._settings.set_string('transport', t.id);
                if (this._settings.get_boolean('enabled'))
                    this._callbacks.onRestart();
                this.syncFromSettings();
            });
            transportSection.addMenuItem(item);
            this._transportItems.set(t.id, item);
        }
        this.menu.addMenuItem(transportSection);

        this.connect('clicked', () => {
            this._settings.set_boolean('enabled', this.checked);
            if (this.checked)
                this._callbacks.onStart();
            else
                this._callbacks.onStop();
            this.syncFromSettings();
        });

        this.syncFromSettings();
    }

    syncFromSettings() {
        const enabled = this._settings.get_boolean('enabled');
        const styleId = this._settings.get_string('style');
        const transportId = this._settings.get_string('transport');

        this.checked = enabled;
        const styleMeta = STYLES.find(s => s.id === styleId) ?? STYLES[0];
        this.subtitle = enabled ? styleMeta.label : 'Off';

        for (const [id, item] of this._styleItems)
            item.setOrnament(id === styleId ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
        for (const [id, item] of this._transportItems)
            item.setOrnament(id === transportId ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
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

        this._indicator = new SpectrumIndicator(this._settings, {
            onStart: () => this._startWorker(),
            onStop: () => this._stopWorker(true),
            onRestart: () => {
                this._stopWorker(false);
                this._startWorker();
            },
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

    _startWorker() {
        this._stopWorker(false);
        const bin = resolveBinary(this._settings);
        const style = this._settings.get_string('style') || 'vu';
        const transport = this._settings.get_string('transport') || 'auto';
        const argv = [bin, 'spectrum', '--style', style, '--transport', transport];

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
            const transport = this._settings.get_string('transport') || 'auto';
            try {
                Gio.Subprocess.new(
                    [bin, 'spectrum', '--off', '--transport', transport],
                    Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE,
                );
            } catch (_e) {
                // Best-effort instant clear; firmware also times out in 2 s.
            }
        }
    }
}
