package io.github.thisisthepy.dsa.agent.channel

import io.github.thisisthepy.dsx.control.v1.Envelope
import io.github.thisisthepy.dsx.control.v1.SystemMessage

/**
 * Which message the envelope carries: one every guest has ([Envelope.BodyCase]), or one of
 * Android's own, which travel in the envelope's place for a system
 * (`SystemMessage.BodyCase`). Null for a case this build does not know.
 */
val Envelope.saidCase: Enum<*>?
    get() = if (bodyCase == Envelope.BodyCase.SYSTEM) system.saidCase else bodyCase
