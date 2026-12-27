// Copyright 2026 The DSA Authors
// SPDX-License-Identifier: Apache-2.0
//
// IRadioSim (android.hardware.radio.sim, version 4): the host's SIM as far as the host tells of it.
// The SIM itself stays the host's: its PIN is given in the host's settings, its programs are not
// reached from here, and nothing on it changes.

#include <aidl/android/hardware/radio/sim/BnRadioSim.h>

#include "radio.h"

namespace dsa::radio {

namespace {

namespace sim = hal::sim;

sim::IccIoResult resultOf(const SimAnswer& from) {
    sim::IccIoResult result;
    result.sw1 = from.sw1;
    result.sw2 = from.sw2;
    result.simResponse = from.data;
    return result;
}

class SimService : public sim::BnRadioSim {
   public:
    explicit SimService(Radio& radio) : mRadio(radio) {}

    ndk::ScopedAStatus setResponseFunctions(const std::shared_ptr<sim::IRadioSimResponse>& response,
                                            const std::shared_ptr<sim::IRadioSimIndication>& indication) override {
        mRadio.simResponse.set(response);
        mRadio.simIndication.set(indication);
        return done();
    }
    ndk::ScopedAStatus responseAcknowledgement() override { return done(); }

    ndk::ScopedAStatus getIccCardStatus(int32_t serial) override {
        const View view = mRadio.view();
        sim::CardStatus card;
        card.gsmUmtsSubscriptionAppIndex = -1;
        card.cdmaSubscriptionAppIndex = -1;
        card.imsSubscriptionAppIndex = -1;
        if (!view.available()) {
            mRadio.simResponse->getIccCardStatusResponse(answer(serial, hal::RadioError::RADIO_NOT_AVAILABLE), card);
            return done();
        }
        if (view.modem->sim == Sim::Absent) {
            card.cardState = sim::CardStatus::STATE_ABSENT;
            mRadio.simResponse->getIccCardStatusResponse(answer(serial), card);
            return done();
        }
        const bool ready = view.modem->sim == Sim::Ready;
        sim::AppStatus app;
        app.appType = sim::AppStatus::APP_TYPE_USIM;
        app.appState = sim::AppStatus::APP_STATE_PIN;
        if (ready) {
            app.appState = sim::AppStatus::APP_STATE_READY;
        }
        app.persoSubstate = ready ? sim::PersoSubstate::READY : sim::PersoSubstate::UNKNOWN;
        app.pin1 = ready ? sim::PinState::DISABLED : sim::PinState::ENABLED_NOT_VERIFIED;
        app.pin2 = sim::PinState::UNKNOWN;
        card.cardState = sim::CardStatus::STATE_PRESENT;
        card.universalPinState = sim::PinState::DISABLED;
        card.gsmUmtsSubscriptionAppIndex = 0;
        card.applications = {app};
        card.iccid = view.modem->simId;
        mRadio.simResponse->getIccCardStatusResponse(answer(serial), card);
        return done();
    }
    ndk::ScopedAStatus getImsiForApp(int32_t serial, const std::string&) override {
        const View view = mRadio.view();
        if (!view.available() || view.modem->sim != Sim::Ready) {
            mRadio.simResponse->getImsiForAppResponse(answer(serial, hal::RadioError::INVALID_SIM_STATE), "");
        } else if (view.modem->subscriber.empty()) {
            mRadio.simResponse->getImsiForAppResponse(answer(serial, hal::RadioError::NO_SUCH_ENTRY), "");
        } else {
            mRadio.simResponse->getImsiForAppResponse(answer(serial), view.modem->subscriber);
        }
        return done();
    }
    ndk::ScopedAStatus iccIoForApp(int32_t serial, const sim::IccIo& io) override {
        mRadio.simResponse->iccIoForAppResponse(
            answer(serial), resultOf(mRadio.view().files.command(io.command, io.fileId, io.p1, io.p2, io.p3)));
        return done();
    }

    // No program of the SIM is there to talk to.
    ndk::ScopedAStatus iccOpenLogicalChannel(int32_t serial, const std::string&, int32_t) override {
        mRadio.simResponse->iccOpenLogicalChannelResponse(answer(serial, hal::RadioError::NO_SUCH_ELEMENT), 0, {});
        return done();
    }
    ndk::ScopedAStatus iccCloseLogicalChannelWithSessionInfo(int32_t serial, const sim::SessionInfo&) override {
        mRadio.simResponse->iccCloseLogicalChannelWithSessionInfoResponse(
            answer(serial, hal::RadioError::INVALID_ARGUMENTS));
        return done();
    }
    ndk::ScopedAStatus iccTransmitApduBasicChannel(int32_t serial, const sim::SimApdu&) override {
        mRadio.simResponse->iccTransmitApduBasicChannelResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus iccTransmitApduLogicalChannel(int32_t serial, const sim::SimApdu&) override {
        mRadio.simResponse->iccTransmitApduLogicalChannelResponse(notSupported(serial), {});
        return done();
    }

    ndk::ScopedAStatus areUiccApplicationsEnabled(int32_t serial) override {
        mRadio.simResponse->areUiccApplicationsEnabledResponse(answer(serial), true);
        return done();
    }
    ndk::ScopedAStatus enableUiccApplications(int32_t serial, bool enable) override {
        mRadio.simResponse->enableUiccApplicationsResponse(enable ? answer(serial) : notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus getFacilityLockForApp(int32_t serial, const std::string&, const std::string&, int32_t,
                                             const std::string&) override {
        mRadio.simResponse->getFacilityLockForAppResponse(answer(serial), 0);
        return done();
    }
    ndk::ScopedAStatus setFacilityLockForApp(int32_t serial, const std::string&, bool, const std::string&, int32_t,
                                             const std::string&) override {
        mRadio.simResponse->setFacilityLockForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus reportStkServiceIsRunning(int32_t serial) override {
        mRadio.simResponse->reportStkServiceIsRunningResponse(answer(serial));
        return done();
    }

    ndk::ScopedAStatus changeIccPin2ForApp(int32_t serial, const std::string&, const std::string&,
                                           const std::string&) override {
        mRadio.simResponse->changeIccPin2ForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus changeIccPinForApp(int32_t serial, const std::string&, const std::string&,
                                          const std::string&) override {
        mRadio.simResponse->changeIccPinForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus supplyIccPin2ForApp(int32_t serial, const std::string&, const std::string&) override {
        mRadio.simResponse->supplyIccPin2ForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus supplyIccPinForApp(int32_t serial, const std::string&, const std::string&) override {
        mRadio.simResponse->supplyIccPinForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus supplyIccPuk2ForApp(int32_t serial, const std::string&, const std::string&,
                                           const std::string&) override {
        mRadio.simResponse->supplyIccPuk2ForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus supplyIccPukForApp(int32_t serial, const std::string&, const std::string&,
                                          const std::string&) override {
        mRadio.simResponse->supplyIccPukForAppResponse(notSupported(serial), -1);
        return done();
    }
    ndk::ScopedAStatus supplySimDepersonalization(int32_t serial, sim::PersoSubstate type,
                                                  const std::string&) override {
        mRadio.simResponse->supplySimDepersonalizationResponse(notSupported(serial), type, -1);
        return done();
    }

    ndk::ScopedAStatus getAllowedCarriers(int32_t serial) override {
        mRadio.simResponse->getAllowedCarriersResponse(notSupported(serial), {}, {});
        return done();
    }
    ndk::ScopedAStatus setAllowedCarriers(int32_t serial, const sim::CarrierRestrictions&,
                                          sim::SimLockMultiSimPolicy) override {
        mRadio.simResponse->setAllowedCarriersResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus getSimPhonebookCapacity(int32_t serial) override {
        mRadio.simResponse->getSimPhonebookCapacityResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus getSimPhonebookRecords(int32_t serial) override {
        mRadio.simResponse->getSimPhonebookRecordsResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus updateSimPhonebookRecords(int32_t serial, const sim::PhonebookRecordInfo&) override {
        mRadio.simResponse->updateSimPhonebookRecordsResponse(notSupported(serial), 0);
        return done();
    }
    ndk::ScopedAStatus requestIccSimAuthentication(int32_t serial, int32_t, const std::string&,
                                                   const std::string&) override {
        mRadio.simResponse->requestIccSimAuthenticationResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus sendEnvelope(int32_t serial, const std::string&) override {
        mRadio.simResponse->sendEnvelopeResponse(notSupported(serial), "");
        return done();
    }
    ndk::ScopedAStatus sendEnvelopeWithStatus(int32_t serial, const std::string&) override {
        mRadio.simResponse->sendEnvelopeWithStatusResponse(notSupported(serial), {});
        return done();
    }
    ndk::ScopedAStatus sendTerminalResponseToSim(int32_t serial, const std::string&) override {
        mRadio.simResponse->sendTerminalResponseToSimResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setCarrierInfoForImsiEncryption(int32_t serial, const sim::ImsiEncryptionInfo&) override {
        mRadio.simResponse->setCarrierInfoForImsiEncryptionResponse(notSupported(serial));
        return done();
    }
    ndk::ScopedAStatus setSimCardPower(int32_t serial, sim::CardPowerState) override {
        mRadio.simResponse->setSimCardPowerResponse(notSupported(serial));
        return done();
    }

    ndk::ScopedAStatus getCdmaSubscription(int32_t) override { return retired(); }
    ndk::ScopedAStatus getCdmaSubscriptionSource(int32_t) override { return retired(); }
    ndk::ScopedAStatus iccCloseLogicalChannel(int32_t, int32_t) override { return retired(); }
    ndk::ScopedAStatus setCdmaSubscriptionSource(int32_t, sim::CdmaSubscriptionSource) override { return retired(); }
    ndk::ScopedAStatus setUiccSubscription(int32_t, const sim::SelectUiccSub&) override { return retired(); }

   private:
    Radio& mRadio;
};

}  // namespace

std::shared_ptr<ndk::ICInterface> makeSim(Radio& radio) { return ndk::SharedRefBase::make<SimService>(radio); }

}  // namespace dsa::radio
