// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// dsa-radio: the guest's radio HAL. It lends Android's telephony the text messages of the host
// computer's modem. init starts it only in a boot the host gives a SIM (dsa-radio.rc).

#include <android/binder_manager.h>
#include <android/binder_process.h>

#include <csignal>
#include <memory>
#include <random>
#include <string>
#include <utility>
#include <vector>

#include "channel_client.h"
#include "log.h"
#include "radio.h"

using namespace dsa::radio;
using dsa::guest::ChannelClient;

int main() {
    signal(SIGPIPE, SIG_IGN);

    ChannelClient* client = nullptr;
    Radio radio([&client](const std::vector<uint8_t>& frame) { return client->send(frame); }, std::random_device{}());
    ChannelClient channel([&radio](const std::vector<uint8_t>& frame) { radio.hostFrame(frame); },
                          [&radio] { radio.channelConnected(); });
    client = &channel;

    // Before the services: a message Android sends goes through the channel.
    ABinderProcess_setThreadPoolMaxThreadCount(2);
    ABinderProcess_startThreadPool();

    const std::string package = "android.hardware.radio.";
    const std::vector<std::pair<std::string, std::shared_ptr<ndk::ICInterface>>> services = {
        {package + "config.IRadioConfig/default", makeConfig(radio)},
        {package + "messaging.IRadioMessaging/slot1", makeMessaging(radio)},
        {package + "modem.IRadioModem/slot1", makeModem(radio)},
        {package + "network.IRadioNetwork/slot1", makeNetwork(radio)},
        {package + "sim.IRadioSim/slot1", makeSim(radio)},
    };
    for (const auto& [instance, service] : services) {
        const binder_status_t status = AServiceManager_addService(service->asBinder().get(), instance.c_str());
        if (status != STATUS_OK) {
            RADIO_LOGE("cannot register %s with the service manager (status %d)", instance.c_str(), status);
            return 1;
        }
    }
    RADIO_LOGI("serving android.hardware.radio; text messages go through the host's modem");

    channel.start();
    ABinderProcess_joinThreadPool();
    return 1;
}
