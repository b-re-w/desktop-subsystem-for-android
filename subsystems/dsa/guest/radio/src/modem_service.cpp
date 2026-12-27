// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// IRadioModem (android.hardware.radio.modem, version 4). Android's radio power is the guest's own:
// airplane mode in Android keeps messages from Android, and the host's modem stays on.

#include <aidl/android/hardware/radio/modem/BnRadioModem.h>

#include "radio.h"

namespace dsa::radio {

namespace modem = hal::modem;

modem::RadioState radioState(const View& view) {
    if (!view.available()) {
        return modem::RadioState::UNAVAILABLE;
    }
    return view.powered ? modem::RadioState::ON : modem::RadioState::OFF;
}

modem::ImeiInfo imeiOf(const Modem& of) {
    modem::ImeiInfo info;
    info.type = modem::ImeiInfo::ImeiType::PRIMARY;
    info.imei = of.deviceId;
    return info;
}

namespace {

constexpr char kModemUuid[] = "dsa.host.modem";
constexpr char kSimUuid[] = "dsa.host.sim";

constexpr int32_t bit(hal::RadioTechnology technology) { return 1 << static_cast<int32_t>(technology); }
constexpr int32_t kTechnologies =
    bit(hal::RadioTechnology::GSM) | bit(hal::RadioTechnology::GPRS) | bit(hal::RadioTechnology::EDGE) |
    bit(hal::RadioTechnology::UMTS) | bit(hal::RadioTechnology::HSDPA) | bit(hal::RadioTechnology::HSUPA) |
    bit(hal::RadioTechnology::HSPA) | bit(hal::RadioTechnology::HSPAP) | bit(hal::RadioTechnology::LTE) |
    bit(hal::RadioTechnology::NR);

class ModemService : public modem::BnRadioModem {
   public:
    explicit ModemService(Radio& radio) : mRadio(radio) {}

    ndk::ScopedAStatus setResponseFunctions(const std::shared_ptr<modem::IRadioModemResponse>& response,
                                            const std::shared_ptr<modem::IRadioModemIndication>& indication) override {
        mRadio.modemResponse.set(response);
        mRadio.modemIndication.set(indication);
        mRadio.modemListens();
        return done();
    }
    ndk::ScopedAStatus responseAcknowledgement() override { return done(); }

    ndk::ScopedAStatus setRadioPower(int32_t serial, bool on, bool, bool) override {
        mRadio.modemResponse->setRadioPowerResponse(answer(serial));
        mRadio.perform([on](Session& session) { return session.power(on); });
        return done();
    }
    ndk::ScopedAStatus requestShutdown(int32_t serial) override {
        mRadio.modemResponse->requestShutdownResponse(answer(serial));
        mRadio.perform([](Session& session) { return session.power(false); });
        return done();
    }

    ndk::ScopedAStatus getImei(int32_t serial) override {
        const View view = mRadio.view();
        if (!view.available()) {
            mRadio.modemResponse->getImeiResponse(answer(serial, hal::RadioError::RADIO_NOT_AVAILABLE), std::nullopt);
        } else if (view.modem->deviceId.empty()) {
            mRadio.modemResponse->getImeiResponse(notSupported(serial), std::nullopt);
        } else {
            mRadio.modemResponse->getImeiResponse(answer(serial), imeiOf(*view.modem));
        }
        return done();
    }
    ndk::ScopedAStatus getBasebandVersion(int32_t serial) override {
        mRadio.modemResponse->getBasebandVersionResponse(answer(serial), "dsa-radio");
        return done();
    }
    ndk::ScopedAStatus getHardwareConfig(int32_t serial) override {
        modem::HardwareConfigModem what;
        what.rilModel = 0;
        what.rat = static_cast<hal::RadioTechnology>(kTechnologies);
        what.maxVoiceCalls = 0;
        what.maxDataCalls = 0;
        what.maxStandby = 1;
        modem::HardwareConfig itself;
        itself.type = modem::HardwareConfig::TYPE_MODEM;
        itself.uuid = kModemUuid;
        itself.state = modem::HardwareConfig::STATE_ENABLED;
        itself.modem = {what};
        modem::HardwareConfigSim slot;
        slot.modemUuid = kModemUuid;
        modem::HardwareConfig sim;
        sim.type = modem::HardwareConfig::TYPE_SIM;
        sim.uuid = kSimUuid;
        sim.state = modem::HardwareConfig::STATE_ENABLED;
        sim.sim = {slot};
        mRadio.modemResponse->getHardwareConfigResponse(answer(serial), {itself, sim});
        return done();
    }
    ndk::ScopedAStatus getModemActivityInfo(int32_t serial) override {
        // The host's modem draws the host's power, not the guest's.
        mRadio.modemResponse->getModemActivityInfoResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus getModemStackStatus(int32_t serial) override {
        mRadio.modemResponse->getModemStackStatusResponse(answer(serial), true);
        return done();
    }
    ndk::ScopedAStatus enableModem(int32_t serial, bool on) override {
        mRadio.modemResponse->enableModemResponse(on ? answer(serial) : notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus getRadioCapability(int32_t serial) override {
        mRadio.modemResponse->getRadioCapabilityResponse(answer(serial), capability());
        return done();
    }
    ndk::ScopedAStatus setRadioCapability(int32_t serial, const modem::RadioCapability&) override {
        mRadio.modemResponse->setRadioCapabilityResponse(notSupported(serial), capability());
        return done();
    }
    ndk::ScopedAStatus sendDeviceState(int32_t serial, modem::DeviceStateType, bool) override {
        mRadio.modemResponse->sendDeviceStateResponse(answer(serial));
        return done();
    }
    ndk::ScopedAStatus nvResetConfig(int32_t serial, modem::ResetNvType) override {
        // The host's modem and what it remembers are the host's.
        mRadio.modemResponse->nvResetConfigResponse(notSupported(serial));
        return done();
    }

    ndk::ScopedAStatus getDeviceIdentity(int32_t) override { return retired(); }
    ndk::ScopedAStatus nvReadItem(int32_t, modem::NvItem) override { return retired(); }
    ndk::ScopedAStatus nvWriteCdmaPrl(int32_t, const std::vector<uint8_t>&) override { return retired(); }
    ndk::ScopedAStatus nvWriteItem(int32_t, const modem::NvWriteItem&) override { return retired(); }

   private:
    static modem::RadioCapability capability() {
        modem::RadioCapability capability;
        capability.session = 0;
        capability.phase = modem::RadioCapability::PHASE_FINISH;
        capability.raf = kTechnologies;
        capability.logicalModemUuid = kModemUuid;
        capability.status = modem::RadioCapability::STATUS_SUCCESS;
        return capability;
    }

    Radio& mRadio;
};

}  // namespace

std::shared_ptr<ndk::ICInterface> makeModem(Radio& radio) { return ndk::SharedRefBase::make<ModemService>(radio); }

}  // namespace dsa::radio
