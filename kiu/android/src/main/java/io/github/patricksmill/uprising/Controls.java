package io.github.patricksmill.uprising;

import android.app.*;
import android.content.*;
import android.hardware.*;
import android.hardware.input.InputManager;
import android.view.*;
import android.widget.*;
import java.util.*;
import static android.view.KeyEvent.*;

final class Controls implements InputManager.InputDeviceListener, SensorEventListener {
    static final int[] KEYS = {KEYCODE_BUTTON_A,KEYCODE_BUTTON_B,KEYCODE_BUTTON_X,KEYCODE_BUTTON_Y,
        KEYCODE_BUTTON_L1,KEYCODE_BUTTON_R1,KEYCODE_BUTTON_L2,KEYCODE_BUTTON_R2,
        KEYCODE_BUTTON_START,KEYCODE_BUTTON_SELECT,KEYCODE_BUTTON_THUMBL,KEYCODE_BUTTON_THUMBR,
        KEYCODE_DPAD_UP,KEYCODE_DPAD_DOWN,KEYCODE_DPAD_LEFT,KEYCODE_DPAD_RIGHT};
    static final String[] NAMES = {"A","B","X","Y","L1","R1","LT","RT","Start","Select","L3","R3","Up","Down","Left","Right"};
    static final String[] ACTIONS = {"Confirm","Back","Select","Pause","Right","Left","Up","Down","R","Attack","X / View","Y","Use power","Dodge","Off"};
    static final int[] DEFAULT = {0,1,10,11,13,8,12,9,3,2,14,14,6,7,5,4};
    /** 2 without the port's hooks, 3 in an Air Battle, 4 in a Land Battle, 1 on a Screen tapped through the top screen, 0 otherwise. */
    static native int scene();
    /** a setting the game reads, numbered as Settings numbers them */
    static native void set(int key,float value);
    static native float get(int key);
    /** whether the game's own menus changed a setting since last asked */
    static native boolean changed();
    private static native void update(int buttons,float x,float y,float rx,float ry,float yaw,float pitch,
            float tx,float ty,float width,float height);

    private final Activity activity;
    private final SharedPreferences prefs;
    private final InputManager devices;
    private final SensorManager sensors;
    private int device = -1, keys, axes;
    private final float dead, gyroGain;
    private float x,y,rx,ry,yaw,pitch;
    float leftX,leftY,rightX,rightY,tx,ty,w,h;
    int virtual;
    final boolean overlay, dynamic, aimStick, dodge;
    private final boolean invertPitch, invertYaw, stickInvertX, stickInvertY;
    private boolean gyroOn;

    Controls(Activity a) {
        activity = a;
        prefs = a.getSharedPreferences("controls",0);
        devices = a.getSystemService(InputManager.class);
        sensors = a.getSystemService(SensorManager.class);
        dead = prefs.getInt("dead",15)/100f;
        gyroGain = prefs.getInt("gyroGain",100)/100f;
        stickInvertX = prefs.getBoolean("stickInvertX",false);
        stickInvertY = prefs.getBoolean("stickInvertY",false);
        overlay = prefs.getBoolean("overlay",true);
        dynamic = prefs.getBoolean("dynamicOverlay",true);
        aimStick = prefs.getBoolean("aimStick",false);
        dodge = prefs.getBoolean("dodgeButton",false);
        invertPitch = prefs.getBoolean("invertPitch",true);
        invertYaw = prefs.getBoolean("invertYaw",true);
    }

    void start() {
        devices.registerInputDeviceListener(this,null);
        for (int id : devices.getInputDeviceIds()) onInputDeviceAdded(id);
        gyroOn = false;
        gyro(prefs.getBoolean("gyro",false));
    }

    /** the phone's gyro aiming on or off, as Settings or the game's Motion Control says */
    void gyro(boolean on) {
        if (on == gyroOn) return;
        gyroOn = on;
        Sensor gyro = sensors.getDefaultSensor(Sensor.TYPE_GYROSCOPE);
        if (on && gyro != null) sensors.registerListener(this,gyro,SensorManager.SENSOR_DELAY_GAME);
        else { sensors.unregisterListener(this); yaw = pitch = 0; send(); }
    }

    void stop() {
        devices.unregisterInputDeviceListener(this);
        sensors.unregisterListener(this);
        gyroOn = false;
        reset();
    }

    void reset() {
        keys = axes = virtual = 0;
        x=y=rx=ry=yaw=pitch=leftX=leftY=rightX=rightY=w=h=0;
        update(-1,0,0,0,0,0,0,0,0,0,0);
    }

    public void onInputDeviceAdded(int id) {
        InputDevice d = devices.getInputDevice(id);
        if (d != null && (d.supportsSource(InputDevice.SOURCE_GAMEPAD) ||
                d.supportsSource(InputDevice.SOURCE_JOYSTICK))) {
            if (device == -1) device = id;
            android.util.Log.i("ZakuroPreview","Controller connected " + d.getName());
        }
    }
    public void onInputDeviceChanged(int id) { if (device == id) reset(); }
    public void onInputDeviceRemoved(int id) {
        if (device == id) { reset(); device = -1; }
    }
    private void select(int id) {
        if (device != id) { keys=axes=0; x=y=rx=ry=0; device=id; }
    }

    boolean key(KeyEvent e) {
        for (int i=0; i<KEYS.length; i++) {
            if (e.getKeyCode()!=KEYS[i]) continue;
            select(e.getDeviceId());
            if (e.getAction()==ACTION_DOWN) keys |= 1<<i;
            else keys &= ~(1<<i);
            send();
            return true;
        }
        return false;
    }

    private float scale(float a,float b) {
        float r = (float)Math.hypot(a,b);
        return r<=dead ? 0 : (Math.min(1,r)-dead)/((1-dead)*r);
    }
    boolean motion(MotionEvent e) {
        if (!e.isFromSource(InputDevice.SOURCE_JOYSTICK) || e.getAction()!=MotionEvent.ACTION_MOVE) return false;
        select(e.getDeviceId());
        float s=scale(e.getX(),e.getY());
        x=e.getX()*s; y=e.getY()*s;
        InputDevice d=e.getDevice();
        boolean z=d!=null && d.getMotionRange(MotionEvent.AXIS_Z)!=null && d.getMotionRange(MotionEvent.AXIS_RZ)!=null;
        float a=e.getAxisValue(z?MotionEvent.AXIS_Z:MotionEvent.AXIS_RX);
        float b=e.getAxisValue(z?MotionEvent.AXIS_RZ:MotionEvent.AXIS_RY);
        s=scale(a,b); rx=a*s; ry=b*s;
        float hx=e.getAxisValue(MotionEvent.AXIS_HAT_X), hy=e.getAxisValue(MotionEvent.AXIS_HAT_Y);
        axes=(hx<-.5?1<<14:hx>.5?1<<15:0) | (hy<-.5?1<<12:hy>.5?1<<13:0);
        if (Math.max(e.getAxisValue(MotionEvent.AXIS_LTRIGGER),e.getAxisValue(MotionEvent.AXIS_BRAKE))>.35) axes|=1<<6;
        if (Math.max(e.getAxisValue(MotionEvent.AXIS_RTRIGGER),e.getAxisValue(MotionEvent.AXIS_GAS))>.35) axes|=1<<7;
        send();
        return true;
    }
    public void onAccuracyChanged(Sensor s,int accuracy) {}
    public void onSensorChanged(SensorEvent e) {
        float a=e.values[0], b=e.values[1];
        switch(activity.getWindowManager().getDefaultDisplay().getRotation()) {
            case Surface.ROTATION_90: pitch=-b; yaw=a; break;
            case Surface.ROTATION_180: pitch=a; yaw=b; break;
            case Surface.ROTATION_270: pitch=b; yaw=-a; break;
            default: pitch=-a; yaw=-b;
        }
        send();
    }
    void send() {
        int mask=virtual;
        for (int i=0;i<KEYS.length;i++) if (((keys|axes)&(1<<i))!=0) {
            int action=prefs.getInt("key"+i,DEFAULT[i]);
            if (action<14) mask|=1<<action;
        }
        float lx=leftX!=0 || leftY!=0?leftX:x, ly=leftX!=0 || leftY!=0?leftY:y;
        float ax=rightX!=0 || rightY!=0?rightX:rx, ay=rightX!=0 || rightY!=0?rightY:ry;
        // the stick's sensitivity is the game's, by the kind of battle
        update(mask,lx,ly,stickInvertX ? -ax : ax,stickInvertY ? -ay : ay,
                (float)Math.toDegrees(invertYaw ? -yaw : yaw)*gyroGain,
                (float)Math.toDegrees(invertPitch ? -pitch : pitch)*gyroGain,tx,ty,w,h);
    }

}
