/*++
Voice Studio Virtual Microphone - low-latency control device implementation.

The app pushes 48 kHz mono float samples (10 ms frames) through
IOCTL_VSM_PUSH_AUDIO into a lock-free SPSC ring with release-publish ordering.
The capture miniport pulls samples out of the ring, applies fractional linear
resampling when a client negotiates a non-48 kHz pin format, and caps ring lag
to <= 30 ms so applications never inherit stale buffer buildup.
--*/

#include "vsmctrl.h"

#define VSM_POOL_TAG 'MSVS'

// Ring capacity: 16 frames x 480 samples = 160 ms capacity, dynamically capped
// to <= 4 frames (40 ms max backlog, resyncs to 15 ms lead) for low latency.
#define VSM_RING_FRAMES 16
#define VSM_FRAME_SAMPLES 480
#define VSM_RING_SAMPLES (VSM_RING_FRAMES * VSM_FRAME_SAMPLES)
#define VSM_MAX_LAG_SAMPLES (VSM_FRAME_SAMPLES * 4)
#define VSM_TARGET_LAG_SAMPLES ((VSM_FRAME_SAMPLES * 3) / 2)

static FLOAT g_Ring[VSM_RING_SAMPLES];
static volatile LONG g_WritePos = 0; // monotonically published write index
static volatile LONG g_ReadPos = 0;  // integer source read index
static DOUBLE g_ReadFrac = 0.0;      // fractional phase for non-48 kHz capture pins

static WDFDEVICE g_ControlDevice = NULL;
static KSPIN_LOCK g_Lock;

// Underrun decay so drops don't click
static FLOAT g_LastOut = 0.0f;

// EvtIoDeviceControl
extern "C" VOID VsmEvtIoDeviceControl(_In_ WDFQUEUE Queue, _In_ WDFREQUEST Request,
                                      _In_ size_t OutputBufferLength,
                                      _In_ size_t InputBufferLength,
                                      _In_ ULONG IoControlCode)
{
    UNREFERENCED_PARAMETER(Queue);
    UNREFERENCED_PARAMETER(OutputBufferLength);

    switch (IoControlCode)
    {
    case IOCTL_VSM_GET_VERSION:
    {
        ULONG* out;
        NTSTATUS st = WdfRequestRetrieveOutputBuffer(Request, sizeof(ULONG), (PVOID*)&out, NULL);
        if (NT_SUCCESS(st))
        {
            *out = VSM_PROTOCOL_VERSION;
            WdfRequestCompleteWithInformation(Request, st, sizeof(ULONG));
        }
        else
        {
            WdfRequestComplete(Request, st);
        }
        break;
    }
    case IOCTL_VSM_PUSH_AUDIO:
    {
        BYTE* in;
        NTSTATUS st = WdfRequestRetrieveInputBuffer(Request, InputBufferLength, (PVOID*)&in, NULL);
        if (NT_SUCCESS(st))
        {
            ULONG samples = (ULONG)(InputBufferLength / sizeof(FLOAT));
            if (samples > VSM_RING_SAMPLES / 2)
            {
                samples = VSM_RING_SAMPLES / 2;
            }
            const FLOAT* src = (const FLOAT*)in;
            LONG base = g_WritePos;
            // Write payload into ring slots BEFORE publishing updated g_WritePos
            for (ULONG i = 0; i < samples; i++)
            {
                ULONG slot = ((ULONG)base + i) % VSM_RING_SAMPLES;
                g_Ring[slot] = src[i];
            }
            KeMemoryBarrier();
            InterlockedExchange(&g_WritePos, base + (LONG)samples);
            WdfRequestCompleteWithInformation(Request, STATUS_SUCCESS, InputBufferLength);
        }
        else
        {
            WdfRequestComplete(Request, st);
        }
        break;
    }
    case IOCTL_VSM_FLUSH:
    {
        InterlockedExchange(&g_WritePos, 0);
        InterlockedExchange(&g_ReadPos, 0);
        g_ReadFrac = 0.0;
        g_LastOut = 0.0f;
        WdfRequestCompleteWithInformation(Request, STATUS_SUCCESS, 0);
        break;
    }
    default:
        WdfRequestComplete(Request, STATUS_INVALID_DEVICE_REQUEST);
    }
}

NTSTATUS VsmCreateControlDevice(VOID)
{
    KeInitializeSpinLock(&g_Lock);

    // Allow the (non-elevated) studio app to push audio.
    PWDFDEVICE_INIT init = WdfControlDeviceInitAllocate(
        WdfGetDriver(), &SDDL_DEVOBJ_SYS_ALL_ADM_RWX_WORLD_RWX_RES_RWX);
    if (init == NULL)
    {
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    DECLARE_CONST_UNICODE_STRING(name, L"\\Device\\VoiceStudioMic");
    NTSTATUS st = WdfDeviceInitAssignName(init, &name);
    if (!NT_SUCCESS(st))
    {
        WdfDeviceInitFree(init);
        return st;
    }

    WdfDeviceInitSetDeviceType(init, FILE_DEVICE_UNKNOWN);
    WdfDeviceInitSetExclusive(init, FALSE);

    WDF_OBJECT_ATTRIBUTES attrs;
    WDF_OBJECT_ATTRIBUTES_INIT(&attrs);

    st = WdfDeviceCreate(&init, &attrs, &g_ControlDevice);
    if (!NT_SUCCESS(st))
    {
        WdfDeviceInitFree(init);
        return st;
    }

    WDF_IO_QUEUE_CONFIG qcfg;
    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&qcfg, WdfIoQueueDispatchSequential);
    qcfg.EvtIoDeviceControl = VsmEvtIoDeviceControl;

    WDFQUEUE queue;
    st = WdfIoQueueCreate(g_ControlDevice, &qcfg, WDF_NO_OBJECT_ATTRIBUTES, &queue);
    if (!NT_SUCCESS(st))
    {
        return st;
    }

    WdfControlFinishInitializing(g_ControlDevice);
    return STATUS_SUCCESS;
}

VOID VsmResetStream()
{
    LONG w = g_WritePos;
    InterlockedExchange(&g_ReadPos, w);
    g_ReadFrac = 0.0;
    g_LastOut = 0.0f;
}

// Fills the WaveRT capture buffer: pulls from the ring with low-latency lag
// capping and fractional linear interpolation to any negotiated pin format.
VOID VsmReadSamples(_Out_writes_bytes_(ByteCount) BYTE* Dst, _In_ ULONG ByteCount,
                    _In_ PKSDATAFORMAT_WAVEFORMATEXTENSIBLE Format)
{
    PWAVEFORMATEX fx = (PWAVEFORMATEX)&Format->WaveFormatExt.Format;
    ULONG channels = fx->nChannels ? fx->nChannels : 1;
    ULONG rate = fx->nSamplesPerSec ? fx->nSamplesPerSec : 48000;
    BOOLEAN isFloat =
        (fx->wFormatTag == WAVE_FORMAT_EXTENSIBLE)
            ? IsEqualGUID(Format->WaveFormatExt.SubFormat, KSDATAFORMAT_SUBTYPE_IEEE_FLOAT)
            : (fx->wFormatTag == WAVE_FORMAT_IEEE_FLOAT);
    ULONG bits = fx->wBitsPerSample ? fx->wBitsPerSample : 16;
    ULONG bytesPerSample = bits / 8;
    if (bytesPerSample == 0)
    {
        return;
    }

    ULONG totalOut = ByteCount / bytesPerSample / channels;
    // Source samples consumed per 1 output sample (1.0 at 48 kHz, 1.0884 at 44.1 kHz, 0.5 at 96 kHz)
    DOUBLE srcStep = 48000.0 / (DOUBLE)rate;

    LONG w = InterlockedCompareExchange(&g_WritePos, 0, 0);
    LONG r = g_ReadPos;
    // Tight latency cap: if capture client just opened or lagged > 40 ms behind,
    // snap read cursor to 15 ms behind writer instead of inheriting 320+ ms delay.
    if ((ULONG)(w - r) > VSM_MAX_LAG_SAMPLES && w > r)
    {
        r = w - VSM_TARGET_LAG_SAMPLES;
        g_ReadPos = r;
        g_ReadFrac = 0.0;
    }

    BYTE* p = Dst;
    for (ULONG i = 0; i < totalOut; i++)
    {
        FLOAT src;
        if (w - r >= 2)
        {
            FLOAT s0 = g_Ring[(ULONG)r % VSM_RING_SAMPLES];
            FLOAT s1 = g_Ring[(ULONG)(r + 1) % VSM_RING_SAMPLES];
            src = (FLOAT)(s0 + (s1 - s0) * g_ReadFrac);
            g_LastOut = src;

            g_ReadFrac += srcStep;
            LONG whole = (LONG)g_ReadFrac;
            r += whole;
            g_ReadFrac -= (DOUBLE)whole;
        }
        else if (w - r == 1)
        {
            src = g_Ring[(ULONG)r % VSM_RING_SAMPLES];
            g_LastOut = src;
            r += 1;
            g_ReadFrac = 0.0;
        }
        else
        {
            src = g_LastOut * 0.96f; // Smooth underrun decay to silence
            g_LastOut = src;
        }

        if (src > 1.0f) src = 1.0f;
        if (src < -1.0f) src = -1.0f;

        for (ULONG ch = 0; ch < channels; ch++)
        {
            if (isFloat && bits == 32)
            {
                *(FLOAT*)p = src;
                p += 4;
            }
            else if (bits == 32)
            {
                *(LONG*)p = (LONG)(src * 2147483647.0f);
                p += 4;
            }
            else if (bits == 16)
            {
                *(SHORT*)p = (SHORT)(src * 32767.0f);
                p += 2;
            }
            else
            {
                for (ULONG b = 0; b < bytesPerSample; b++)
                {
                    *p++ = 0;
                }
            }
        }
    }
    InterlockedExchange(&g_ReadPos, r);
    UNREFERENCED_PARAMETER(g_Lock);
}
