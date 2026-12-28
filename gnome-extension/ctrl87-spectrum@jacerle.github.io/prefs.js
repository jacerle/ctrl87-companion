import Adw from 'gi://Adw';

import {ExtensionPreferences} from 'resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js';

const STYLES = [
    {id: 'vu', label: 'Spectrum Bars', subtitle: 'Classic 16-band vertical bars with peak caps'},
    {id: 'mirror', label: 'Winamp Mirror', subtitle: 'Symmetrical bars radiating from center'},
    {id: 'fire', label: 'Audio Fire', subtitle: 'Audio-reactive upward flame heatmap'},
    {id: 'scope', label: 'Oscilloscope', subtitle: '2-pixel-wide real-time audio waveform'},
    {id: 'tunnel', label: 'Milkdrop', subtitle: 'Beat-triggered shockwave rings and audio-warped plasma'},
    {id: 'rain', label: 'Matrix Rain', subtitle: 'Audio-driven digital rain streaks'},
    {id: 'headbopper', label: 'Headbopper', subtitle: 'Rhythm-bobbing Hotline Miami character head'},
];

export default class Ctrl87SpectrumPreferences extends ExtensionPreferences {
    fillPreferencesWindow(window) {
        const settings = this.getSettings();

        const page = new Adw.PreferencesPage({
            title: 'Visualizations',
            icon_name: 'audio-x-generic-symbolic',
        });

        const group = new Adw.PreferencesGroup({
            title: 'Quick Settings Menu',
            description:
                'Choose which visualizations appear in the Quick Settings dropdown. ' +
                'Colour themes and characters can be customized in the Ctrl87 Companion app (Assets tab).',
        });

        const rows = new Map();
        const getVisibleSet = () => new Set(settings.get_strv('visible-styles'));

        const saveVisible = () => {
            const selected = STYLES.filter(s => rows.get(s.id)?.active).map(s => s.id);
            settings.set_strv('visible-styles', selected);
        };

        const initial = getVisibleSet();
        for (const s of STYLES) {
            const row = new Adw.SwitchRow({
                title: s.label,
                subtitle: s.subtitle,
                active: initial.has(s.id),
            });
            row.connect('notify::active', () => saveVisible());
            group.add(row);
            rows.set(s.id, row);
        }

        page.add(group);
        window.add(page);
    }
}
