// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// What the radio HAL's five interfaces share: the session with the host, and the callbacks of
// Android's telephony. Each change the host reports goes to the callbacks at once, and nothing
// here runs between the calls and the host's messages.

#pragma once

#include <cstdint>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <vector>

#include <aidl/android/hardware/radio/RadioResponseInfo.h>
#include <aidl/android/hardware/radio/config/IRadioConfigIndication.h>
#include <aidl/android/hardware/radio/config/IRadioConfigResponse.h>
#include <aidl/android/hardware/radio/messaging/IRadioMessagingIndication.h>
#include <aidl/android/hardware/radio/messaging/IRadioMessagingResponse.h>
#include <aidl/android/hardware/radio/modem/IRadioModemIndication.h>
#include <aidl/android/hardware/radio/modem/IRadioModemResponse.h>
#include <aidl/android/hardware/radio/network/IRadioNetworkIndication.h>
#include <aidl/android/hardware/radio/network/IRadioNetworkResponse.h>
#include <aidl/android/hardware/radio/sim/IRadioSimIndication.h>
#include <aidl/android/hardware/radio/sim/IRadioSimResponse.h>

#include "radio_session.h"
#include "sim_files.h"

namespace dsa::radio {

namespace hal = ::aidl::android::hardware::radio;

// A callback of Android's. Until Android sets it, calls go to one that does nothing.
template <typename Interface, typename Nobody>
class Callback {
   public:
    Callback() : mCallback(ndk::SharedRefBase::make<Nobody>()) {}

    void set(const std::shared_ptr<Interface>& callback) {
        const std::lock_guard<std::mutex> lock(mLock);
        if (callback) {
            mCallback = callback;
        }
    }

    std::shared_ptr<Interface> operator->() const {
        const std::lock_guard<std::mutex> lock(mLock);
        return mCallback;
    }

   private:
    mutable std::mutex mLock;
    std::shared_ptr<Interface> mCallback;
};

// What the modem is like for Android at one moment.
struct View {
    std::optional<Modem> modem;
    SimFiles files;
    bool powered = true;
    bool inService = false;

    // Whether the host's modem said what it is like, its SIM too. Until then Android is told that
    // the radio is not available, and asks for everything once it is.
    bool available() const { return modem && modem->sim != Sim::Unknown; }
};

class Radio {
   public:
    using Sender = std::function<bool(const std::vector<uint8_t>&)>;

    Radio(Sender send, uint32_t firstId) : mSend(std::move(send)), mSession(firstId) {}

    void hostFrame(const std::vector<uint8_t>& frame);
    void channelConnected();

    View view() const;
    // One call into the session, and all that follows from it. False when it was about something
    // that is not there.
    bool perform(const std::function<Actions(Session&)>& call);

    // Android's telephony set these callbacks, and hears what there is now.
    void modemListens();
    void networkListens();

    Callback<hal::config::IRadioConfigResponse, hal::config::IRadioConfigResponseDefault> configResponse;
    Callback<hal::config::IRadioConfigIndication, hal::config::IRadioConfigIndicationDefault> configIndication;
    Callback<hal::messaging::IRadioMessagingResponse, hal::messaging::IRadioMessagingResponseDefault>
        messagingResponse;
    Callback<hal::messaging::IRadioMessagingIndication, hal::messaging::IRadioMessagingIndicationDefault>
        messagingIndication;
    Callback<hal::modem::IRadioModemResponse, hal::modem::IRadioModemResponseDefault> modemResponse;
    Callback<hal::modem::IRadioModemIndication, hal::modem::IRadioModemIndicationDefault> modemIndication;
    Callback<hal::network::IRadioNetworkResponse, hal::network::IRadioNetworkResponseDefault> networkResponse;
    Callback<hal::network::IRadioNetworkIndication, hal::network::IRadioNetworkIndicationDefault>
        networkIndication;
    Callback<hal::sim::IRadioSimResponse, hal::sim::IRadioSimResponseDefault> simResponse;
    Callback<hal::sim::IRadioSimIndication, hal::sim::IRadioSimIndicationDefault> simIndication;

   private:
    View viewLocked() const;
    void tellChanges(const View& before, const View& now);

    Sender mSend;
    // Held around every call into the session and what follows from it, so that the host and Android
    // hear things in the order they happened. The calls out do not wait: Android's callbacks are
    // oneway, and the daemon only queues a frame.
    mutable std::mutex mLock;
    Session mSession;
    SimFiles mFiles;
};

hal::RadioResponseInfo answer(int32_t serial, hal::RadioError error = hal::RadioError::NONE);
inline hal::RadioResponseInfo notSupported(int32_t serial) {
    return answer(serial, hal::RadioError::REQUEST_NOT_SUPPORTED);
}
inline ndk::ScopedAStatus done() { return ndk::ScopedAStatus::ok(); }
// A call for CDMA, or one the interface no longer has a use for. Android does not make them.
inline ndk::ScopedAStatus retired() { return ndk::ScopedAStatus::fromExceptionCode(EX_UNSUPPORTED_OPERATION); }

// What the interfaces answer and also tell on their own.
hal::modem::RadioState radioState(const View& view);
hal::modem::ImeiInfo imeiOf(const Modem& modem);
hal::network::SignalStrength signalOf(const View& view);
std::vector<hal::config::SimSlotStatus> simSlots(const View& view);

// The interfaces. Each keeps `radio`, which outlives it.
std::shared_ptr<ndk::ICInterface> makeConfig(Radio& radio);
std::shared_ptr<ndk::ICInterface> makeMessaging(Radio& radio);
std::shared_ptr<ndk::ICInterface> makeModem(Radio& radio);
std::shared_ptr<ndk::ICInterface> makeNetwork(Radio& radio);
std::shared_ptr<ndk::ICInterface> makeSim(Radio& radio);

}  // namespace dsa::radio
