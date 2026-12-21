package io.github.patricksmill.uprising;

import android.graphics.*;
import android.util.SparseIntArray;
import android.view.*;

final class TouchPad extends View {
    private Controls pad;
    void setControls(Controls controls){pad=controls;scene=-1;invalidate();}
    private final Paint paint=new Paint(Paint.ANTI_ALIAS_FLAG);
    private final SparseIntArray fingers=new SparseIntArray();
    private final String[] labels={"Move","Aim","A","B","Attack","Power","Pause","◀","▶","Dodge"};
    private final int[] bits={0,0,1,2,512,4096,8,32,16,8192};
    private final float[] cx=new float[10],cy=new float[10];
    private float unit;
    /** Controls.scene() once it has held a moment: 2 without the port's hooks, 3 an Air Battle, 4 a Land Battle, else nothing (-1) */
    private int scene=-1, seen=-1, steady=0;
    private final Runnable poll=new Runnable(){public void run(){
        // a Row toggled on the game's More Controls is kept, Motion Control turns the gyro
        if(Settings.pull(getContext()))pad.gyro(Settings.controls(getContext()).getBoolean("gyro",false));
        int now=pad.dynamic ? Controls.scene() : 2;
        steady=now==seen ? steady+1 : 0;
        seen=now;
        // controls hide at once but show only after 3 polls (300 ms) on the same
        // scene, so a Screen's transition doesn't flash them
        int shown=now<2 ? -1 : steady>=3 ? now : scene;
        if(shown!=scene){scene=shown;invalidate();}
        postDelayed(this,100);
    }};
    /** Nothing by default: the game's own buttons are tapped. A Land Battle (2) shows its
     *  controls but A and B, an Air Battle (3) the ◀ ▶ camera's too; without hooks (2) all; Dodge (9) when turned on,
     *  the Aim stick (1) only when asked for, as a drag on the game aims. */
    private boolean shown(int i){
        if(!pad.overlay || (i==1 && !pad.aimStick) || (i==9 && !pad.dodge))return false;
        if(scene==3)return i!=2 && i!=3 && i!=7 && i!=8;
        if(scene==4)return i!=2 && i!=3;
        return scene==2;
    }
    protected void onAttachedToWindow(){super.onAttachedToWindow();post(poll);}
    protected void onDetachedFromWindow(){removeCallbacks(poll);super.onDetachedFromWindow();}
    TouchPad(android.content.Context c, Controls controls) {
        super(c);
        pad=controls;
        paint.setTextAlign(Paint.Align.CENTER);
    }
    protected void onSizeChanged(int w,int h,int oldW,int oldH) {
        if (oldW > 0 && oldH > 0) clear();
        unit=Math.min(48*getResources().getDisplayMetrics().density,Math.min(w,h)/8f);
        float[] xs={1.5f,-1.5f,-.7f,-1.9f,-.75f, .75f, -0.75f, .75f,1.95f,-2.05f};
        float[] ys={1.65f,1.65f,3.6f,3.6f,5f,5f,-.8f,3.6f,3.6f,5f};
        for(int i=0;i<cx.length;i++){
            cx[i]=(xs[i]<0?w:0)+xs[i]*unit;
            cy[i]=(ys[i]>0?h:0)-ys[i]*unit;
        }
    }
    private float radius(int i){return unit*(i<2?1.15f:.55f);}
    private void circle(Canvas c,float x,float y,float r,boolean down){
        paint.setStyle(Paint.Style.FILL);
        paint.setColor(down?0xb3418de8:0x66303946);
        c.drawCircle(x,y,r,paint);
        paint.setStyle(Paint.Style.STROKE);
        paint.setStrokeWidth(unit*.025f);
        paint.setColor(0xaaffffff);
        c.drawCircle(x,y,r,paint);
    }
    protected void onDraw(Canvas c){
        for(int i=0;i<cx.length;i++){
            if(!shown(i))continue;
            circle(c,cx[i],cy[i],radius(i),(pad.virtual&bits[i])!=0);
            if(i<2)circle(c,cx[i]+(i==0?pad.leftX:pad.rightX)*unit*.72f,
                cy[i]+(i==0?pad.leftY:pad.rightY)*unit*.72f,unit*.42f,true);
            paint.setStyle(Paint.Style.FILL);
            paint.setColor(0xedffffff);
            paint.setTextSize(unit*(labels[i].length()>3?.26f:.38f));
            c.drawText(labels[i],cx[i],cy[i]+paint.getTextSize()*.35f,paint);
        }
    }
    void clear(){ fingers.clear(); pad.reset(); invalidate(); }
    public boolean onTouchEvent(MotionEvent e){
        int action=e.getActionMasked(),idx=e.getActionIndex();
        if(action==MotionEvent.ACTION_CANCEL){clear();return true;}
        if(action==MotionEvent.ACTION_DOWN || action==MotionEvent.ACTION_POINTER_DOWN){
            int hit=-1;
            for(int i=0;i<cx.length;i++){
                if(shown(i) && Math.hypot(e.getX(idx)-cx[i],e.getY(idx)-cy[i])<=radius(i)){hit=i;break;}
            }
            fingers.put(e.getPointerId(idx),hit);
        }else if(action==MotionEvent.ACTION_UP || action==MotionEvent.ACTION_POINTER_UP)
            fingers.delete(e.getPointerId(idx));
        pad.virtual=0;
        pad.w=pad.h=pad.leftX=pad.leftY=pad.rightX=pad.rightY=0;
        for(int i=0;i<e.getPointerCount();i++){
            int n=fingers.get(e.getPointerId(i),-2);
            if(n==-2)continue;
            float x=e.getX(i),y=e.getY(i);
            if(n<0){pad.tx=x;pad.ty=y;pad.w=getWidth();pad.h=getHeight();}
            else if(n<2){
                float dx=x-cx[n],dy=y-cy[n];
                float length=Math.max(unit*.9f,(float)Math.hypot(dx,dy));
                if(n==0){pad.leftX=dx/length;pad.leftY=dy/length;}
                else{pad.rightX=dx/length;pad.rightY=dy/length;}
            }else pad.virtual|=bits[n];
        }
        pad.send();invalidate();return true;
    }
}
