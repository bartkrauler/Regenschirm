package io.github.bartkrauler.regenschirm.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.coroutineScope

/**
 * Two-phase refresh: [mainFetch], then [publishFirst] immediately (never waiting
 * for the place job created by [placeJobFactory]), then [loadRest] with that job,
 * then [publishFinal]. The place job's scope is this function's scope, so the
 * first publish cannot be blocked by reverse geocoding.
 */
suspend fun runRefreshPhases(
    placeJobFactory: suspend CoroutineScope.() -> Deferred<Result<Unit>>?,
    mainFetch: suspend () -> Unit,
    publishFirst: suspend () -> Unit,
    loadRest: suspend CoroutineScope.(Deferred<Result<Unit>>?) -> Unit,
    publishFinal: suspend () -> Unit,
) = coroutineScope {
    val placeJob = placeJobFactory()
    mainFetch()
    publishFirst()
    loadRest(placeJob)
    publishFinal()
}
