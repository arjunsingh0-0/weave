package org.weave.android.service

import android.annotation.SuppressLint
import android.bluetooth.BluetoothManager
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.content.Context
import android.os.ParcelUuid
import android.util.Log
import java.security.MessageDigest
import java.util.UUID

/**
 * Apple-Continuity-inspired BLE Advertiser (`0000FE77-0000-1000-8000-00805F9B34FB`).
 * Broadcasts an ultra-low-power BLE Continuity beacon with an optional 8-byte Mesh Account Tag
 * so your Linux GNOME machines detect your phone over Bluetooth even without a Wi-Fi router!
 */
class WeaveBleContinuity(private val context: Context) {
    private var advertiser: BluetoothLeAdvertiser? = null
    private var callback: AdvertiseCallback? = null

    @SuppressLint("MissingPermission")
    fun startAdvertising(meshAccountKey: String?) {
        stopAdvertising()
        val bm = context.getSystemService(BluetoothManager::class.java) ?: return
        val adapter = bm.adapter ?: return
        if (!adapter.isEnabled) return
        val adv = adapter.bluetoothLeAdvertiser ?: return

        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_POWER)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .setConnectable(false)
            .build()

        val tag = deriveMeshTag(meshAccountKey ?: "weave-default")
        val data = AdvertiseData.Builder()
            .setIncludeDeviceName(false)
            .addServiceUuid(SERVICE_PARCEL_UUID)
            .addServiceData(SERVICE_PARCEL_UUID, tag)
            .build()

        val cb = object : AdvertiseCallback() {
            override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
                Log.i("WeaveBLE", "BLE Continuity beacon active")
            }

            override fun onStartFailure(errorCode: Int) {
                Log.w("WeaveBLE", "BLE advertise skipped/failed (code=$errorCode)")
            }
        }

        runCatching {
            adv.startAdvertising(settings, data, cb)
            advertiser = adv
            callback = cb
        }.onFailure {
            Log.w("WeaveBLE", "BLE advertise unavailable: ${it.message}")
        }
    }

    @SuppressLint("MissingPermission")
    fun stopAdvertising() {
        val cb = callback
        if (cb != null) {
            runCatching { advertiser?.stopAdvertising(cb) }
        }
        callback = null
        advertiser = null
    }

    companion object {
        val SERVICE_UUID: UUID = UUID.fromString("0000fe77-0000-1000-8000-00805f9b34fb")
        val SERVICE_PARCEL_UUID = ParcelUuid(SERVICE_UUID)

        fun deriveMeshTag(accountKey: String): ByteArray {
            val md = MessageDigest.getInstance("SHA-256")
            md.update("weave-mesh-account-v1:".toByteArray(Charsets.UTF_8))
            md.update(accountKey.trim().toByteArray(Charsets.UTF_8))
            return md.digest().copyOf(8)
        }
    }
}
