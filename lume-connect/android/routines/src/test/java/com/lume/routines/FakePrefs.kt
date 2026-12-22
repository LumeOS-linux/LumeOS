package com.lume.routines

import android.content.SharedPreferences

/** SharedPreferences in memory; [refuse] makes every commit fail and change nothing. */
class FakePrefs(val map: MutableMap<String, Any?> = mutableMapOf(), var refuse: Boolean = false) : SharedPreferences {
    override fun getAll(): MutableMap<String, *> = map
    override fun getString(k: String, d: String?): String? = map[k] as String? ?: d
    @Suppress("UNCHECKED_CAST")
    override fun getStringSet(k: String, d: MutableSet<String>?): MutableSet<String>? = map[k] as MutableSet<String>? ?: d
    override fun getInt(k: String, d: Int): Int = map[k] as Int? ?: d
    override fun getLong(k: String, d: Long): Long = map[k] as Long? ?: d
    override fun getFloat(k: String, d: Float): Float = map[k] as Float? ?: d
    override fun getBoolean(k: String, d: Boolean): Boolean = map[k] as Boolean? ?: d
    override fun contains(k: String): Boolean = k in map
    override fun registerOnSharedPreferenceChangeListener(l: SharedPreferences.OnSharedPreferenceChangeListener?) = Unit
    override fun unregisterOnSharedPreferenceChangeListener(l: SharedPreferences.OnSharedPreferenceChangeListener?) = Unit
    override fun edit(): SharedPreferences.Editor = object : SharedPreferences.Editor {
        val todo = mutableListOf<() -> Unit>()
        fun put(k: String, v: Any?) = apply { todo += { map[k] = v } }
        override fun putString(k: String, v: String?) = put(k, v)
        override fun putStringSet(k: String, v: MutableSet<String>?) = put(k, v)
        override fun putInt(k: String, v: Int) = put(k, v)
        override fun putLong(k: String, v: Long) = put(k, v)
        override fun putFloat(k: String, v: Float) = put(k, v)
        override fun putBoolean(k: String, v: Boolean) = put(k, v)
        override fun remove(k: String) = apply { todo += { map.remove(k) } }
        override fun clear() = apply { todo += { map.clear() } }
        override fun commit(): Boolean {
            if (refuse) return false
            todo.forEach { it() }
            return true
        }
        override fun apply() { commit() }
    }
}
