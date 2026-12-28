package com.norfbay.nbcode

import android.app.Activity
import android.app.Application
import android.os.Bundle

class NBCodeApp : Application() {
    /** Windows of the app that can be seen. */
    private var seen = 0

    override fun onCreate() {
        super.onCreate()
        registerActivityLifecycleCallbacks(object : ActivityLifecycleCallbacks {
            override fun onActivityStarted(activity: Activity) {
                if (activity is ShareActivity) return
                if (seen == 0) Lock.back()
                seen += 1
            }

            override fun onActivityStopped(activity: Activity) {
                if (activity is ShareActivity) return
                seen -= 1
                if (seen == 0 && !activity.isChangingConfigurations) Lock.left(activity, (activity as? MainActivity)?.isChoosing == true)
            }

            override fun onActivityCreated(activity: Activity, state: Bundle?) {}
            override fun onActivityResumed(activity: Activity) {}
            override fun onActivityPaused(activity: Activity) {}
            override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) {}
            override fun onActivityDestroyed(activity: Activity) {}
        })
    }
}
