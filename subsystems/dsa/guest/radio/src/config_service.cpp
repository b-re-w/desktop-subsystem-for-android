// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// IRadioConfig (android.hardware.radio.config, version 4): one modem with one SIM.

#include <aidl/android/hardware/radio/config/BnRadioConfig.h>
#include <aidl/android/hardware/radio/sim/CardStatus.h>

#include "radio.h"

namespace dsa::radio {

namespace config = hal::config;

std::vector<config::SimSlotStatus> simSlots(const View& view) {
    const bool present = view.available() && view.modem->sim != Sim::Absent;
    config::SimPortInfo port;
    port.iccId = present ? view.modem->simId : "";
    port.logicalSlotId = 0;
    port.portActive = true;
    config::SimSlotStatus slot;
    slot.cardState = hal::sim::CardStatus::STATE_ABSENT;
    if (present) {
        slot.cardState = hal::sim::CardStatus::STATE_PRESENT;
    }
    slot.portInfo = {port};
    return {slot};
}

namespace {

class Config : public config::BnRadioConfig {
   public:
    explicit Config(Radio& radio) : mRadio(radio) {}

    ndk::ScopedAStatus getHalDeviceCapabilities(int32_t serial) override {
        // True: without what only a data connection of the guest's own through the modem needs.
        mRadio.configResponse->getHalDeviceCapabilitiesResponse(answer(serial), true);
        return done();
    }
    ndk::ScopedAStatus getNumOfLiveModems(int32_t serial) override {
        mRadio.configResponse->getNumOfLiveModemsResponse(answer(serial), 1);
        return done();
    }
    ndk::ScopedAStatus getPhoneCapability(int32_t serial) override {
        config::PhoneCapability capability;
        capability.maxActiveData = 0;
        capability.maxActiveInternetData = 0;
        capability.isInternetLingeringSupported = false;
        capability.logicalModemIds = {0};
        capability.maxActiveVoice = 0;
        mRadio.configResponse->getPhoneCapabilityResponse(answer(serial), capability);
        return done();
    }
    ndk::ScopedAStatus getSimSlotsStatus(int32_t serial) override {
        const View view = mRadio.view();
        if (view.available()) {
            mRadio.configResponse->getSimSlotsStatusResponse(answer(serial), simSlots(view));
        } else {
            mRadio.configResponse->getSimSlotsStatusResponse(answer(serial, hal::RadioError::RADIO_NOT_AVAILABLE),
                                                             {});
        }
        return done();
    }
    ndk::ScopedAStatus setNumOfLiveModems(int32_t serial, int8_t count) override {
        mRadio.configResponse->setNumOfLiveModemsResponse(only(serial, count == 1));
        return done();
    }
    ndk::ScopedAStatus setPreferredDataModem(int32_t serial, int8_t modem) override {
        mRadio.configResponse->setPreferredDataModemResponse(only(serial, modem == 0));
        return done();
    }
    ndk::ScopedAStatus setResponseFunctions(
        const std::shared_ptr<config::IRadioConfigResponse>& response,
        const std::shared_ptr<config::IRadioConfigIndication>& indication) override {
        mRadio.configResponse.set(response);
        mRadio.configIndication.set(indication);
        return done();
    }
    ndk::ScopedAStatus setSimSlotsMapping(int32_t serial, const std::vector<config::SlotPortMapping>& map) override {
        const bool same = map.size() == 1 && map[0].physicalSlotId == 0 && map[0].portId == 0;
        mRadio.configResponse->setSimSlotsMappingResponse(only(serial, same));
        return done();
    }
    ndk::ScopedAStatus getSimultaneousCallingSupport(int32_t serial) override {
        mRadio.configResponse->getSimultaneousCallingSupportResponse(answer(serial), {});
        return done();
    }
    ndk::ScopedAStatus getSimTypeInfo(int32_t serial) override {
        mRadio.configResponse->getSimTypeInfoResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus setSimType(int32_t serial, const std::vector<config::SimType>&) override {
        mRadio.configResponse->setSimTypeResponse(notSupported(serial));
        return done();
    }

   private:
    static hal::RadioResponseInfo only(int32_t serial, bool valid) {
        return answer(serial, valid ? hal::RadioError::NONE : hal::RadioError::INVALID_ARGUMENTS);
    }

    Radio& mRadio;
};

}  // namespace

std::shared_ptr<ndk::ICInterface> makeConfig(Radio& radio) { return ndk::SharedRefBase::make<Config>(radio); }

}  // namespace dsa::radio
