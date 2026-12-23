package io.github.jacerle.ctrl87

import android.app.Application
import io.github.jacerle.ctrl87.data.SettingsRepository
import io.github.jacerle.ctrl87.transport.KeyboardClient
import io.github.jacerle.ctrl87.transport.TransportManager

class Ctrl87Application : Application() {
    lateinit var settings: SettingsRepository
        private set
    lateinit var transportManager: TransportManager
        private set
    lateinit var keyboardClient: KeyboardClient
        private set

    override fun onCreate() {
        super.onCreate()
        settings = SettingsRepository(this)
        transportManager = TransportManager(this)
        keyboardClient = KeyboardClient(transportManager)
    }
}
