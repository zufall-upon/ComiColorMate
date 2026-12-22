#pragma once
// The CPU's answer for a few rows of a Q4_0 matrix product, to compare the GPU's with.
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <vector>
namespace ffn_check {
constexpr size_t block=32,block_bytes=18; // f16 scale, then 32 4-bit values
inline float half(uint16_t h){
 const uint32_t s=(uint32_t)(h>>15)<<31,e=(h>>10)&31,m=h&1023;
 if(e==0){const float v=std::ldexp((float)m,-24);return s?-v:v;}
 const uint32_t u=s|((e==31?255u:e+112u)<<23)|(m<<13);
 float v;std::memcpy(&v,&u,4);return v;
}
// row: k/32 blocks; x: k values
inline double dot(const uint8_t* row,const float* x,size_t k){
 double sum=0;
 for(size_t b=0;b<k/block;b++,row+=block_bytes,x+=block){
  uint16_t h;std::memcpy(&h,row,2);
  double part=0;
  for(size_t j=0;j<block/2;j++){
   const uint8_t q=row[2+j];
   part+=((int)(q&15)-8)*(double)x[j]+((int)(q>>4)-8)*(double)x[j+block/2];
  }
  sum+=part*half(h);
 }
 return sum;
}
// The same values in -1..1 every time.
inline std::vector<float> pattern(size_t n){
 std::vector<float> v(n);uint32_t s=0x9e3779b9u;
 for(auto& x:v){s^=s<<13;s^=s>>17;s^=s<<5;x=(float)(s>>8)/8388608.f-1.f;}
 return v;
}
struct Error {
 double off=0,all=0;
 void add(double got,double want){off+=(got-want)*(got-want);all+=want*want;}
 // relative RMS error; NaN when a value was NaN
 double value()const{return all>0?std::sqrt(off/all):(off==0?0:INFINITY);}
};
// GPU arithmetic in half precision stays far below this; memory that is not shared is far above.
constexpr double limit=0.05;
inline bool good(double e){return e<=limit;} // false for NaN
}
