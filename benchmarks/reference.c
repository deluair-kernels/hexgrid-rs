#define _POSIX_C_SOURCE 200809L
#include <h3api.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

static const double radians = 0x1.1df46a2529d39p-6;
static uint16_t lut[1024];

static void init(void) {
    const unsigned digit[4][4] = {{0,1,3,2},{0,3,1,2},{2,3,1,0},{2,1,3,0}};
    const unsigned flip[4] = {1,0,0,3};
    for (unsigned key = 0; key < 1024; ++key) {
        unsigned state = key & 3, bits = 0;
        for (int b = 3; b >= 0; --b) {
            unsigned ij = ((key >> (b+5)) & 2) | ((key >> (b+2)) & 1);
            unsigned d = digit[state][ij];
            bits = (bits << 2) | d;
            state ^= flip[d];
        }
        lut[key] = (bits << 2) | state;
    }
}

static unsigned quantize(double u) {
    double s = sqrt(1 + 3*fabs(u));
    unsigned i = (unsigned)((u < 0 ? 2-s : s) * 0x1p29);
    return i > 0x3fffffff ? 0x3fffffff : i;
}

static uint64_t s2(double lat, double lon, int level) {
    double r = cos(lat), x = r*cos(lon), y = r*sin(lon), z = sin(lat);
    unsigned f;
    double u, v;
    if (fabs(x)>fabs(y) && fabs(x)>fabs(z)) {
        if (x>0) { f=0; u=y/x; v=z/x; }
        else { f=3; u=z/x; v=y/x; }
    } else if (fabs(y)>fabs(z)) {
        if (y>0) { f=1; u=-x/y; v=z/y; }
        else { f=4; u=z/y; v=-x/y; }
    } else {
        if (z>0) { f=2; u=-x/z; v=-y/z; }
        else { f=5; u=-y/z; v=-x/z; }
    }
    unsigned i=quantize(u), j=quantize(v), state=f&1;
    uint64_t pos=0;
    for (int shift=28; shift>=0; shift-=4) {
        unsigned code=lut[(((i>>shift)&15)<<6) | (((j>>shift)&15)<<2) | state];
        pos=(pos<<8) | (code>>2);
        state=code&3;
    }
    uint64_t bit=UINT64_C(1)<<(2*(30-level));
    return ((((uint64_t)f<<61) | (pos<<1)) & -bit) | bit;
}

static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec*1000000000 + t.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc!=5) return 1;
    int h3=!strcmp(argv[1],"h3"), level=atoi(argv[2]);
    if (level<0 || level>(h3?15:30)) return 1;
    FILE *in=fopen(argv[3],"rb");
    if (!in || fseek(in,0,SEEK_END)) return 1;
    long size=ftell(in);
    if (size<=0 || size%16) return 1;
    rewind(in);
    size_t n=size/16;
    double *data=malloc(size);
    H3Index *out=malloc(n*sizeof(*out));
    if (!data || !out || fread(data,16,n,in)!=n) return 1;
    fclose(in);
    init();
    for (int run=0; run<10; ++run) {
        uint64_t t=now();
        for (size_t i=0; i<n; ++i) {
            LatLng p={data[i]*radians,data[n+i]*radians};
            if (h3) {
                if (latLngToCell(&p,level,out+i)) return 1;
            } else out[i]=s2(p.lat,p.lng,level);
        }
        __asm__ volatile("" : : "r"(out) : "memory");
        uint64_t dt=now()-t;
        if (run) printf("%llu\n",(unsigned long long)dt);
    }
    FILE *file=fopen(argv[4],"wb");
    if (!file || fwrite(out,sizeof(*out),n,file)!=n || fclose(file)) return 1;
    free(out);
    free(data);
    return 0;
}
