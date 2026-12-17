package android.net;

import android.content.Context;
import android.os.Looper;

/**
 * A network of the device's, told to the framework by whoever runs it (a system API).
 * Declarations only: the class comes from the framework.
 */
public abstract class NetworkAgent {
    public NetworkAgent(Context context, Looper looper, String logTag, NetworkCapabilities nc,
            LinkProperties lp, NetworkScore score, NetworkAgentConfig config,
            NetworkProvider provider) {
        throw new RuntimeException("Stub!");
    }

    public Network register() {
        throw new RuntimeException("Stub!");
    }

    public void markConnected() {
        throw new RuntimeException("Stub!");
    }

    public void unregister() {
        throw new RuntimeException("Stub!");
    }

    public void sendLinkProperties(LinkProperties linkProperties) {
        throw new RuntimeException("Stub!");
    }

    public void sendNetworkCapabilities(NetworkCapabilities networkCapabilities) {
        throw new RuntimeException("Stub!");
    }
}
